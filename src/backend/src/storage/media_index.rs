//! Media palette/hue storage and the colour-gallery query.
//!
//! Palette analysis is cheap and works without any model, so it has its own
//! queue and table: the gallery can be built on cached images while image
//! embeddings are still an optional pass. Embeddings follow the same contract
//! as bookmark vectors: normalised f32 little-endian, keyed by model, derived
//! and disposable, cascade-deleted with the media row.

use super::database::Database;
use crate::models::{Media, MediaType};
use crate::{Error, Result};
use eterea_logic::media_url::{best_avatar_url, best_media_url};
use eterea_logic::palette::{MediaPalette, PaletteColor};
use rusqlite::params;
use tracing::warn;

/// One media row waiting in a queue.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingMedia {
    pub media_id: i64,
    pub bookmark_id: String,
    pub url: String,
    pub media_type: String,
    pub preview_url: Option<String>,
    pub poster_url: Option<String>,
}

/// One stored image vector and the post that owns it.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaEmbedding {
    pub media_id: i64,
    pub bookmark_id: String,
    pub vector: Vec<f32>,
}

/// Which surface of the app requests one offline-vault URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VaultTargetKind {
    /// A post image (feed and detail request the large rendition).
    Image,
    /// A video/GIF poster image.
    Poster,
    /// An author avatar.
    Avatar,
}

/// One image URL the app can request and the offline vault should hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultTarget {
    /// The image kind, because the cache key includes it.
    pub kind: VaultTargetKind,
    /// The exact URL the shell requests.
    pub url: String,
}

/// One image-search hit joined to its post, for the CLI and the app.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaHit {
    pub media_id: i64,
    pub bookmark_id: String,
    pub url: String,
    pub media_type: String,
    pub alt_text: Option<String>,
    pub handle: String,
    pub content: String,
    pub tweeted_at: i64,
}

/// How the wall orders its tiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GalleryOrder {
    /// Chromatic hue 0→359, then neutral by lightness: the default spectrum.
    #[default]
    HueAscending,
    /// The same wheel the other way round.
    HueDescending,
    /// Lightest first across the whole archive; hue breaks ties.
    Lightness,
}

impl GalleryOrder {
    /// SQL ordering for this mode. A constant, never caller input.
    fn clause(self) -> &'static str {
        match self {
            Self::HueAscending => {
                "ORDER BY (ma.hue IS NULL) ASC, ma.hue ASC, ma.lightness ASC, ma.media_id ASC"
            }
            Self::HueDescending => {
                "ORDER BY (ma.hue IS NULL) ASC, ma.hue DESC, ma.lightness DESC, ma.media_id ASC"
            }
            Self::Lightness => "ORDER BY ma.lightness ASC, ma.hue ASC, ma.media_id ASC",
        }
    }

    /// Neutral tiles form a section only in the hue orders.
    fn has_neutral_section(self) -> bool {
        !matches!(self, Self::Lightness)
    }
}

/// One tile of the colour gallery.
#[derive(Debug, Clone, PartialEq)]
pub struct GalleryItem {
    pub media_id: i64,
    pub bookmark_id: String,
    pub display_url: String,
    pub media_type: String,
    pub alt: Option<String>,
    pub width: i64,
    pub height: i64,
    /// `None` for a low-chroma (mono) image; mono items sort after the spectrum.
    pub hue: Option<f32>,
    /// Author handle without the `@`.
    pub handle: String,
    /// Post time, epoch seconds.
    pub tweeted_at: i64,
    pub chroma: f32,
    pub lightness: f32,
}

impl Database {
    pub fn pending_media_palettes(&self, limit: usize) -> Result<Vec<PendingMedia>> {
        self.pending_media("media_palette_queue", limit)
    }

    pub fn pending_media_embeddings(&self, limit: usize) -> Result<Vec<PendingMedia>> {
        self.pending_media("media_embedding_queue", limit)
    }

    fn pending_media(&self, queue: &str, limit: usize) -> Result<Vec<PendingMedia>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        // The table name is a constant chosen by the caller above, never input.
        let sql = format!(
            "SELECT m.id, m.bookmark_id, m.url, m.media_type, m.preview_url, m.poster_url
             FROM {queue} q JOIN media m ON m.id = q.media_id
             ORDER BY q.queued_at, q.media_id LIMIT ?1"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok(PendingMedia {
                media_id: row.get(0)?,
                bookmark_id: row.get(1)?,
                url: row.get(2)?,
                media_type: row.get(3)?,
                preview_url: row.get(4)?,
                poster_url: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Store the palette/hue analysis and clear its queue row.
    pub fn store_media_palette(&self, media_id: i64, palette: &MediaPalette) -> Result<()> {
        self.store_media_analysis(media_id, palette, 0, 0)
    }

    /// Store the analysis, filling the media row's missing pixel size from the
    /// decoded image so the gallery can keep the real aspect ratio. A size the
    /// import already carried is never overwritten.
    pub fn store_media_analysis(
        &self,
        media_id: i64,
        palette: &MediaPalette,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let colors: Vec<[f32; 4]> = palette
            .colors
            .iter()
            .map(|color: &PaletteColor| [color.lab[0], color.lab[1], color.lab[2], color.weight])
            .collect();
        let palette_json = serde_json::to_string(&colors)?;
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute(
            "INSERT OR REPLACE INTO media_analysis
                 (media_id, hue, chroma, lightness, palette_json, analyzed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, CAST(strftime('%s', 'now') AS INTEGER))",
            params![
                media_id,
                palette.hue,
                palette.chroma,
                palette.lightness,
                palette_json
            ],
        )?;
        transaction.execute(
            "DELETE FROM media_palette_queue WHERE media_id = ?1",
            params![media_id],
        )?;
        if width > 0 && height > 0 {
            transaction.execute(
                "UPDATE media SET width = ?2, height = ?3
                 WHERE id = ?1 AND (width IS NULL OR width <= 0 OR height IS NULL OR height <= 0)",
                params![media_id, i64::from(width), i64::from(height)],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Store one normalised image embedding and clear its queue row.
    pub fn store_media_embedding(&self, media_id: i64, model: &str, vector: &[f32]) -> Result<()> {
        if model.trim().is_empty() {
            return Err(Error::Other("embedding model name is empty".into()));
        }
        let mut normalized = vector.to_vec();
        if !eterea_logic::semantic::normalize(&mut normalized) {
            return Err(Error::Other(format!(
                "embedding for media {media_id} is empty, zero or non-finite"
            )));
        }
        let bytes: Vec<u8> = normalized
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute(
            "INSERT OR REPLACE INTO media_embeddings
                 (media_id, model, dim, vector, indexed_at)
             VALUES (?1, ?2, ?3, ?4, CAST(strftime('%s', 'now') AS INTEGER))",
            params![media_id, model, normalized.len() as i64, bytes],
        )?;
        transaction.execute(
            "DELETE FROM media_embedding_queue WHERE media_id = ?1",
            params![media_id],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Drop one queue row without analysing it, for bytes that can never be
    /// fetched or decoded (gone post, unsupported image).
    pub fn drop_pending_media(&self, queue: &str, media_id: i64) -> Result<()> {
        if queue != "media_palette_queue" && queue != "media_embedding_queue" {
            return Err(Error::Other("unknown media queue".into()));
        }
        self.conn.execute(
            &format!("DELETE FROM {queue} WHERE media_id = ?1"),
            params![media_id],
        )?;
        Ok(())
    }

    pub fn media_palette_status(&self) -> Result<(i64, i64)> {
        let analyzed = self
            .conn
            .query_row("SELECT COUNT(*) FROM media_analysis", [], |row| row.get(0))?;
        let pending =
            self.conn
                .query_row("SELECT COUNT(*) FROM media_palette_queue", [], |row| {
                    row.get(0)
                })?;
        Ok((analyzed, pending))
    }

    pub fn media_embedding_status(&self, model: &str) -> Result<(i64, i64)> {
        let indexed = self.conn.query_row(
            "SELECT COUNT(*) FROM media_embeddings WHERE model = ?1",
            params![model],
            |row| row.get(0),
        )?;
        let pending =
            self.conn
                .query_row("SELECT COUNT(*) FROM media_embedding_queue", [], |row| {
                    row.get(0)
                })?;
        Ok((indexed, pending))
    }

    /// Every stored image vector for one model, with the post it belongs to.
    /// Malformed rows are skipped with a warning instead of poisoning a scan.
    pub fn load_media_embeddings(&self, model: &str) -> Result<Vec<MediaEmbedding>> {
        let mut statement = self.conn.prepare(
            "SELECT e.media_id, m.bookmark_id, e.dim, e.vector
             FROM media_embeddings e JOIN media m ON m.id = e.media_id
             WHERE e.model = ?1
             ORDER BY e.media_id",
        )?;
        let rows = statement.query_map(params![model], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Vec<u8>>(3)?,
            ))
        })?;
        let mut loaded = Vec::new();
        for row in rows {
            let (media_id, bookmark_id, dim, bytes) = row?;
            let dim = usize::try_from(dim).unwrap_or(0);
            if dim == 0 || bytes.len() != dim * 4 {
                warn!(target: "eterea::media", media_id, "skipping malformed media embedding");
                continue;
            }
            let (chunks, _remainder) = bytes.as_chunks::<4>();
            let vector: Vec<f32> = chunks
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect();
            loaded.push(MediaEmbedding {
                media_id,
                bookmark_id,
                vector,
            });
        }
        Ok(loaded)
    }

    /// Change token for one model's image vectors: row count and newest write.
    /// A cached scan matrix is stale when either differs.
    pub fn media_embedding_fingerprint(&self, model: &str) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(indexed_at), 0)
             FROM media_embeddings WHERE model = ?1",
            params![model],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Display rows for image-search hits, in the order the ids were asked.
    pub fn media_hits(&self, media_ids: &[i64]) -> Result<Vec<MediaHit>> {
        if media_ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; media_ids.len()].join(", ");
        let sql = format!(
            "SELECT m.id, m.bookmark_id, m.url, m.media_type, m.alt_text,
                    b.author_handle, b.content, b.tweeted_at
             FROM media m JOIN bookmarks b ON b.id = m.bookmark_id
             WHERE m.id IN ({placeholders})"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            rusqlite::params_from_iter(media_ids.iter().copied()),
            |row| {
                Ok(MediaHit {
                    media_id: row.get(0)?,
                    bookmark_id: row.get(1)?,
                    url: row.get(2)?,
                    media_type: row.get(3)?,
                    alt_text: row.get(4)?,
                    handle: row.get(5)?,
                    content: row.get(6)?,
                    tweeted_at: row.get(7)?,
                })
            },
        )?;
        let mut hits: std::collections::HashMap<i64, MediaHit> =
            std::collections::HashMap::with_capacity(media_ids.len());
        for row in rows {
            let hit = row?;
            hits.insert(hit.media_id, hit);
        }
        Ok(media_ids.iter().filter_map(|id| hits.remove(id)).collect())
    }

    /// Every image URL the shell can request, for the offline vault pass.
    ///
    /// The list mirrors the derivations in `eterea-logic::media_url` and
    /// `eterea-logic::gallery`: post images ask for the large and the small
    /// renditions (feed/detail and wall), video and GIF posters the same, and
    /// avatars the 400×400 rendition. Quoted posts contribute their author
    /// avatar and their media, so a quote card works offline too: quoted
    /// images use `Image`, while quoted video/GIF posters are planned under
    /// both `Image` (the quote-card thumbnail the shell requests) and `Poster`
    /// (the other media surfaces). Results are deduplicated by kind and URL;
    /// the CLI pass adds its own dedupe across rows that share an image.
    pub fn media_vault_targets(&self) -> Result<Vec<VaultTarget>> {
        use std::collections::HashSet;

        let mut seen: HashSet<(VaultTargetKind, String)> = HashSet::new();
        let mut targets = Vec::new();
        let mut push = |kind: VaultTargetKind, url: String| {
            if !url.is_empty() && seen.insert((kind, url.clone())) {
                targets.push(VaultTarget { kind, url });
            }
        };

        let mut statement = self
            .conn
            .prepare("SELECT url, media_type, COALESCE(poster_url, ''), COALESCE(preview_url, '') FROM media")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (url, media_type, poster, preview) = row?;
            match media_type.as_str() {
                "image" => {
                    let large = best_media_url(&url);
                    let small = eterea_logic::gallery::small_media_url(&url);
                    push(VaultTargetKind::Image, large);
                    push(VaultTargetKind::Image, small);
                }
                "video" | "gif" => {
                    let source = if poster.is_empty() { preview } else { poster };
                    if source.is_empty() {
                        continue;
                    }
                    let large = best_media_url(&source);
                    let small = eterea_logic::gallery::small_media_url(&source);
                    push(VaultTargetKind::Poster, large.clone());
                    if small != large {
                        push(VaultTargetKind::Poster, small);
                    }
                }
                _ => {}
            }
        }

        let mut statement = self.conn.prepare(
            "SELECT author_profile_image FROM bookmarks
             WHERE author_profile_image IS NOT NULL AND author_profile_image <> ''
             UNION
             SELECT author_profile_image FROM quoted_tweets
             WHERE author_profile_image IS NOT NULL AND author_profile_image <> ''",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            push(VaultTargetKind::Avatar, best_avatar_url(&row?));
        }

        let mut statement = self
            .conn
            .prepare("SELECT media_json FROM quoted_tweets WHERE media_json LIKE '[{%'")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            let Ok(media) = serde_json::from_str::<Vec<Media>>(&row?) else {
                continue;
            };
            for item in media {
                match item.media_type {
                    MediaType::Image => push(VaultTargetKind::Image, best_media_url(&item.url)),
                    MediaType::Video | MediaType::Gif => {
                        let source = item.poster_url.or(item.preview_url);
                        if let Some(source) = source {
                            let poster = best_media_url(&source);
                            // The quote-card thumbnail is requested as `Image`;
                            // other media surfaces still ask for `Poster`.
                            push(VaultTargetKind::Image, poster.clone());
                            push(VaultTargetKind::Poster, poster);
                        }
                    }
                    MediaType::Unknown => {}
                }
            }
        }

        Ok(targets)
    }

    /// Every analysed tile in wall order: chromatic by hue, then neutral by
    /// lightness. The wall cuts this one list into columns, so it is read whole
    /// rather than paged; a page boundary would show as a seam at every page.
    /// Returns the tiles and how many of them are chromatic (the rest are mono).
    pub fn gallery_snapshot(&self, order: GalleryOrder) -> Result<(Vec<GalleryItem>, usize)> {
        let sql = format!(
            r#"SELECT ma.media_id, m.bookmark_id,
                      CASE WHEN m.media_type = 'image' THEN m.url
                           ELSE COALESCE(NULLIF(m.poster_url, ''), NULLIF(m.preview_url, ''), m.url)
                      END AS display_url,
                      m.media_type, m.alt_text,
                      COALESCE(m.width, 0), COALESCE(m.height, 0),
                      ma.hue, ma.chroma, ma.lightness,
                      b.author_handle, b.tweeted_at
               FROM media_analysis ma
               JOIN media m ON m.id = ma.media_id
               JOIN bookmarks b ON b.id = m.bookmark_id
               {}"#,
            order.clause()
        );
        let mut statement = self.conn.prepare(&sql)?;
        let items = statement
            .query_map([], |row| {
                Ok(GalleryItem {
                    media_id: row.get(0)?,
                    bookmark_id: row.get(1)?,
                    display_url: row.get(2)?,
                    media_type: row.get(3)?,
                    alt: row.get(4)?,
                    width: row.get(5)?,
                    height: row.get(6)?,
                    hue: row.get(7)?,
                    chroma: row.get(8)?,
                    lightness: row.get(9)?,
                    handle: row.get(10)?,
                    tweeted_at: row.get(11)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let chromatic = if order.has_neutral_section() {
            items.iter().filter(|item| item.hue.is_some()).count()
        } else {
            items.len()
        };
        Ok((items, chromatic))
    }

    /// Re-queue analysed media whose row still has no pixel size, so one more
    /// pass can fetch the bytes and record the aspect ratio the masonry needs.
    pub fn requeue_media_missing_dimensions(&self) -> Result<usize> {
        let changed = self.conn.execute(
            "INSERT OR REPLACE INTO media_palette_queue (media_id, queued_at)
             SELECT m.id, CAST(strftime('%s', 'now') AS INTEGER) FROM media m
             JOIN media_analysis ma ON ma.media_id = m.id
             WHERE m.width IS NULL OR m.width <= 0 OR m.height IS NULL OR m.height <= 0",
            [],
        )?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Bookmark, BookmarkBuilder};
    use chrono::{TimeZone, Utc};

    fn bookmark(id: &str, url: &str) -> Bookmark {
        BookmarkBuilder::new()
            .tweet_url(format!("https://x.com/gallery/status/{id}"))
            .content(format!("gallery fixture {id}"))
            .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 12, 0, 0).unwrap())
            .author_handle("gallery")
            .author_name("Gallery")
            .add_media(url)
            .build()
            .unwrap()
    }

    fn palette(hue: Option<f32>, lightness: f32) -> MediaPalette {
        MediaPalette {
            hue,
            chroma: 30.0,
            lightness,
            colors: vec![PaletteColor {
                lab: [lightness, 20.0, 10.0],
                weight: 1.0,
            }],
        }
    }

    fn fixture() -> Database {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[
            bookmark("1", "https://pbs.twimg.com/media/one.jpg"),
            bookmark("2", "https://pbs.twimg.com/media/two.jpg"),
            bookmark("3", "https://pbs.twimg.com/media/three.jpg"),
        ])
        .unwrap();
        db
    }

    #[test]
    fn media_inserts_queue_palette_and_embedding_work() {
        let db = fixture();
        assert_eq!(db.pending_media_palettes(10).unwrap().len(), 3);
        assert_eq!(db.pending_media_embeddings(10).unwrap().len(), 3);
        let pending = db.pending_media_palettes(1).unwrap();
        assert_eq!(pending[0].media_type, "image");
        assert!(pending[0].url.starts_with("https://"));
    }

    #[test]
    fn storing_the_palette_clears_only_its_queue() {
        let db = fixture();
        let pending = db.pending_media_palettes(10).unwrap();
        let media_id = pending[0].media_id;
        db.store_media_palette(media_id, &palette(Some(210.0), 40.0))
            .unwrap();
        assert_eq!(db.media_palette_status().unwrap(), (1, 2));
        assert_eq!(db.pending_media_embeddings(10).unwrap().len(), 3);
    }

    #[test]
    fn gallery_sorts_by_hue_and_puts_mono_last() {
        let db = fixture();
        let pending = db.pending_media_palettes(10).unwrap();
        db.store_media_palette(pending[0].media_id, &palette(Some(300.0), 40.0))
            .unwrap();
        db.store_media_palette(pending[1].media_id, &palette(Some(30.0), 60.0))
            .unwrap();
        db.store_media_palette(pending[2].media_id, &palette(None, 50.0))
            .unwrap();

        let (items, chromatic) = db.gallery_snapshot(GalleryOrder::HueAscending).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(chromatic, 2, "the mono tile is neutral, not chromatic");
        assert_eq!(items[0].hue, Some(30.0));
        assert_eq!(items[1].hue, Some(300.0));
        assert_eq!(items[2].hue, None);
        assert_eq!(items[2].bookmark_id, pending[2].bookmark_id);
        assert_eq!(items[0].handle, "gallery");
        assert!(items[0].tweeted_at > 0, "the wall carries the post time");
    }

    #[test]
    fn the_wall_can_order_by_lightness_without_a_neutral_section() {
        let db = fixture();
        let pending = db.pending_media_palettes(10).unwrap();
        db.store_media_palette(pending[0].media_id, &palette(Some(300.0), 20.0))
            .unwrap();
        db.store_media_palette(pending[1].media_id, &palette(Some(30.0), 80.0))
            .unwrap();
        db.store_media_palette(pending[2].media_id, &palette(None, 50.0))
            .unwrap();

        let (items, chromatic) = db.gallery_snapshot(GalleryOrder::Lightness).unwrap();
        assert_eq!(chromatic, 3, "one section, so every tile is in it");
        assert_eq!(items[0].lightness, 20.0);
        assert_eq!(items[1].lightness, 50.0);
        assert_eq!(items[2].lightness, 80.0);

        let (_, chromatic) = db.gallery_snapshot(GalleryOrder::HueAscending).unwrap();
        assert_eq!(chromatic, 2, "the hue order still has a neutral section");
    }

    #[test]
    fn analysis_fills_a_missing_size_but_never_overwrites_one() {
        let db = fixture();
        let pending = db.pending_media_palettes(10).unwrap();
        // The second row already knows its size, as a newer import would.
        db.conn
            .execute(
                "UPDATE media SET width = 800, height = 600 WHERE id = ?1",
                params![pending[1].media_id],
            )
            .unwrap();
        db.store_media_analysis(pending[0].media_id, &palette(Some(10.0), 50.0), 1200, 900)
            .unwrap();
        db.store_media_analysis(pending[1].media_id, &palette(Some(20.0), 50.0), 300, 300)
            .unwrap();

        let size = |media_id: i64| -> (i64, i64) {
            db.conn
                .query_row(
                    "SELECT width, height FROM media WHERE id = ?1",
                    params![media_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        };
        assert_eq!(size(pending[0].media_id), (1200, 900));
        assert_eq!(
            size(pending[1].media_id),
            (800, 600),
            "a size the import already carried wins"
        );
    }

    #[test]
    fn requeue_picks_up_analysed_rows_without_a_size() {
        let db = fixture();
        let pending = db.pending_media_palettes(10).unwrap();
        // A pass that could not read the size leaves the row to be retried.
        db.store_media_palette(pending[0].media_id, &palette(Some(120.0), 50.0))
            .unwrap();
        assert_eq!(db.media_palette_status().unwrap(), (1, 2));
        assert_eq!(db.requeue_media_missing_dimensions().unwrap(), 1);
        assert_eq!(db.media_palette_status().unwrap(), (1, 3));
    }

    #[test]
    fn deleting_a_bookmark_cascades_media_analysis() {
        let db = fixture();
        let pending = db.pending_media_palettes(10).unwrap();
        db.store_media_palette(pending[0].media_id, &palette(Some(120.0), 50.0))
            .unwrap();
        db.conn
            .execute(
                "DELETE FROM bookmarks WHERE id = ?1",
                params![pending[0].bookmark_id],
            )
            .unwrap();
        assert_eq!(db.media_palette_status().unwrap(), (0, 2));
        assert!(db
            .gallery_snapshot(GalleryOrder::HueAscending)
            .unwrap()
            .0
            .is_empty());
    }

    #[test]
    fn media_embedding_round_trip_and_validation() {
        let db = fixture();
        let media_id = db.pending_media_embeddings(1).unwrap()[0].media_id;
        db.store_media_embedding(media_id, "siglip2", &[3.0, 4.0])
            .unwrap();
        assert_eq!(db.media_embedding_status("siglip2").unwrap(), (1, 2));
        assert!(db
            .store_media_embedding(media_id, "siglip2", &[0.0, 0.0])
            .is_err());
        assert!(db.store_media_embedding(media_id, "", &[1.0, 0.0]).is_err());
    }

    #[test]
    fn offline_targets_mirror_the_shells_requested_urls() {
        use crate::models::{Media, MediaType, QuotedTweet};

        let db = Database::open_memory().unwrap();
        let mut video = Media::new(
            "https://pbs.twimg.com/ext_tw_video_thumb/9/pu/img/vid.jpg",
            MediaType::Video,
        );
        video.poster_url = Some("https://pbs.twimg.com/video/poster.jpg".to_string());
        let mut quoted_video = Media::new("https://x.com/video/status/9", MediaType::Video);
        quoted_video.poster_url =
            Some("https://pbs.twimg.com/ext_tw_video_thumb/8/pu/img/quoted.jpg".to_string());
        let mut quote = QuotedTweet::new(
            "https://x.com/other/status/9",
            "quoted body",
            Some(Utc.with_ymd_and_hms(2024, 5, 2, 9, 0, 0).unwrap()),
            "other",
            "Other",
        );
        quote.author_profile_image =
            Some("https://pbs.twimg.com/profile_images/2/q_normal.jpg".to_string());
        // A quoted video comes first, as the quote card's thumbnail key does.
        quote.media = vec![
            quoted_video,
            Media::new("https://pbs.twimg.com/media/quoted.jpg", MediaType::Image),
        ];

        let post = BookmarkBuilder::new()
            .tweet_url("https://x.com/vault/status/1")
            .content("offline targets")
            .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 12, 0, 0).unwrap())
            .author_handle("vault")
            .author_name("Vault")
            .author_profile_image("https://pbs.twimg.com/profile_images/1/a_normal.jpg")
            .add_media_metadata(Media::new(
                "https://pbs.twimg.com/media/one?format=jpg&name=small",
                MediaType::Image,
            ))
            .add_media_metadata(video)
            .quoted(quote)
            .build()
            .unwrap();
        // A second post with the same avatar and image must not duplicate the
        // vault entries: the key is kind and URL.
        let twin = BookmarkBuilder::new()
            .tweet_url("https://x.com/vault/status/2")
            .content("same images")
            .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 13, 0, 0).unwrap())
            .author_handle("vault")
            .author_name("Vault")
            .author_profile_image("https://pbs.twimg.com/profile_images/1/a_normal.jpg")
            .add_media_metadata(Media::new(
                "https://pbs.twimg.com/media/one?format=jpg&name=small",
                MediaType::Image,
            ))
            .build()
            .unwrap();
        db.insert_bookmarks(&[post, twin]).unwrap();

        let targets = db.media_vault_targets().unwrap();
        let has = |kind: VaultTargetKind, url: &str| {
            targets
                .iter()
                .any(|target| target.kind == kind && target.url == url)
        };
        // Image: the feed asks for `large`, the wall for `small`.
        assert!(has(
            VaultTargetKind::Image,
            "https://pbs.twimg.com/media/one?format=jpg&name=large"
        ));
        assert!(has(
            VaultTargetKind::Image,
            "https://pbs.twimg.com/media/one?format=jpg&name=small"
        ));
        // Video poster: a still image at the poster URL, large and small.
        assert!(has(
            VaultTargetKind::Poster,
            "https://pbs.twimg.com/video/poster.jpg?name=large"
        ));
        assert!(has(
            VaultTargetKind::Poster,
            "https://pbs.twimg.com/video/poster.jpg?name=small"
        ));
        // Avatars: the 400x400 rendition, once for both posts.
        assert!(has(
            VaultTargetKind::Avatar,
            "https://pbs.twimg.com/profile_images/1/a_400x400.jpg"
        ));
        // Quote cards: their author avatar and their media preview.
        assert!(has(
            VaultTargetKind::Avatar,
            "https://pbs.twimg.com/profile_images/2/q_400x400.jpg"
        ));
        assert!(has(
            VaultTargetKind::Image,
            "https://pbs.twimg.com/media/quoted.jpg?name=large"
        ));
        // Quoted video poster: the shell asks for the quote-card thumbnail as
        // `Image`, while the other media surfaces still ask for `Poster`.
        for kind in [VaultTargetKind::Image, VaultTargetKind::Poster] {
            assert!(
                has(
                    kind,
                    "https://pbs.twimg.com/ext_tw_video_thumb/8/pu/img/quoted.jpg?name=large"
                ),
                "quoted video poster planned as {kind:?}"
            );
        }
        assert_eq!(
            targets
                .iter()
                .filter(|target| target.kind == VaultTargetKind::Avatar
                    && target.url.contains("profile_images/1/"))
                .count(),
            1,
            "one request URL means one vault entry"
        );
    }
}
