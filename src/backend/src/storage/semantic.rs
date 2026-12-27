//! Optional semantic index: stored vectors, the embedding queue, and the
//! keyword/vector hybrid ranking.
//!
//! The index is inert unless something writes vectors through
//! [`Database::store_embedding`]; the desktop app does not call these methods
//! yet. What is fixed here is the storage contract: vectors are keyed to a
//! model name, stored L2-normalised as `f32` little-endian, and derived from
//! the archive, so deleting a bookmark or changing the model drops them instead
//! of mixing embedding spaces.
//!
//! The embedding queue is fed by schema triggers on `bookmarks` and
//! `quoted_tweets`, which makes the queue the cursor for a background indexer:
//! a restart loses nothing, and a re-embed is just another queue row.

use super::database::Database;
use crate::{Error, Result};
use eterea_logic::semantic as vectors;
use rusqlite::params;
use tracing::warn;

/// How much more the vector ranking counts than the relaxed keyword ranking in
/// the fused order. Exact keyword matches still contribute as a tie-breaker.
pub const SEMANTIC_WEIGHT: f32 = 2.0;
/// Name stored with vectors produced by the shipped embedder.
pub const DEFAULT_MODEL: &str = "embeddinggemma-2-int4-768d-v1";
/// Reciprocal-rank-fusion constant, matching the semantic-search proposal.
pub const RRF_RANK_CONSTANT: usize = 60;
/// Candidates taken from each side before fusion.
pub const HYBRID_CANDIDATES: usize = 200;
/// How the image ranking weighs against the keyword and text rankings. An
/// image match is evidence about a post's media, not its words, so it counts
/// below the text vector but above a mere keyword coincidence.
pub const IMAGE_WEIGHT: f32 = 1.0;

/// Similarity below which an image hit is not offered to the fusion.
///
/// Calibrated on the live archive (eight related and four unrelated queries,
/// top-9 scores): related tops land at 0.117-0.159, unrelated tops at
/// 0.097-0.118, and the tail of every list reaches 0.09. SigLIP's absolute
/// cosine baseline on this corpus is high enough that a floor cannot separate
/// "related" from "unrelated" by itself; 0.10 trims the tail (3 of 72 plausible
/// top-9 hits and 9 of 36 unrelated ones) without cutting a good top result.
/// The ranking weight, not the floor, is what keeps image-only hits below text
/// matches. See docs/design/offline-media.md for the measurement.
pub const IMAGE_MIN_SIMILARITY: f32 = 0.10;

impl Database {
    /// Queue one bookmark for embedding, for callers that change text without
    /// going through a trigger (for example a repair pass).
    pub fn queue_embedding(&self, bookmark_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO embedding_queue (bookmark_id, queued_at)
             VALUES (?1, CAST(strftime('%s', 'now') AS INTEGER))",
            params![bookmark_id],
        )?;
        Ok(())
    }

    /// Queue several bookmarks for embedding inside the caller's transaction.
    ///
    /// Tag edits and duplicate merges change indexed tag text without updating
    /// the `bookmarks` row, so the schema triggers cannot see them; callers
    /// invoke this after rebuilding `tags_text`.
    pub(crate) fn queue_embeddings(&self, bookmark_ids: &[String]) -> Result<()> {
        if bookmark_ids.is_empty() {
            return Ok(());
        }
        let mut statement = self.conn.prepare_cached(
            "INSERT OR REPLACE INTO embedding_queue (bookmark_id, queued_at)
             VALUES (?1, CAST(strftime('%s', 'now') AS INTEGER))",
        )?;
        for bookmark_id in bookmark_ids {
            statement.execute(params![bookmark_id])?;
        }
        Ok(())
    }

    /// Bookmark ids waiting to be embedded, oldest request first.
    pub fn pending_embeddings(&self, limit: usize) -> Result<Vec<String>> {
        let mut statement = self.conn.prepare(
            "SELECT bookmark_id FROM embedding_queue
             ORDER BY queued_at, bookmark_id LIMIT ?1",
        )?;
        let ids = statement
            .query_map(params![limit as i64], |row| row.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    pub fn pending_embedding_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM embedding_queue", [], |row| row.get(0))?)
    }

    /// Store one normalised vector and clear its queue row.
    ///
    /// The vector is normalised here so every reader can use a dot product as
    /// cosine similarity. Empty, zero, non-finite or mis-shaped input is
    /// rejected rather than written.
    pub fn store_embedding(&self, bookmark_id: &str, model: &str, vector: &[f32]) -> Result<()> {
        if model.trim().is_empty() {
            return Err(Error::Other("embedding model name is empty".into()));
        }
        let mut normalized = vector.to_vec();
        if !vectors::normalize(&mut normalized) {
            return Err(Error::Other(format!(
                "embedding for {bookmark_id} is empty, zero or non-finite"
            )));
        }
        let bytes: Vec<u8> = normalized
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute(
            "INSERT OR REPLACE INTO post_embeddings
                 (bookmark_id, model, dim, vector, indexed_at)
             VALUES (?1, ?2, ?3, ?4, CAST(strftime('%s', 'now') AS INTEGER))",
            params![bookmark_id, model, normalized.len() as i64, bytes],
        )?;
        transaction.execute(
            "DELETE FROM embedding_queue WHERE bookmark_id = ?1",
            params![bookmark_id],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Vectors stored for one model, decoded and ready to score.
    pub fn load_embeddings(&self, model: &str) -> Result<Vec<(String, Vec<f32>)>> {
        let mut statement = self
            .conn
            .prepare("SELECT bookmark_id, dim, vector FROM post_embeddings WHERE model = ?1")?;
        let rows = statement.query_map(params![model], |row| {
            let id: String = row.get(0)?;
            let dim: i64 = row.get(1)?;
            let bytes: Vec<u8> = row.get(2)?;
            Ok((id, dim, bytes))
        })?;
        let mut loaded = Vec::new();
        for row in rows {
            let (id, dim, bytes) = row?;
            let dim = usize::try_from(dim).unwrap_or(0);
            if dim == 0 || bytes.len() != dim * 4 {
                warn!(target: "eterea::semantic", bookmark_id = %id, "skipping malformed embedding");
                continue;
            }
            let (chunks, _remainder) = bytes.as_chunks::<4>();
            let values: Vec<f32> = chunks
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect();
            loaded.push((id, values));
        }
        Ok(loaded)
    }

    pub fn embedding_count(&self, model: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM post_embeddings WHERE model = ?1",
            params![model],
            |row| row.get(0),
        )?)
    }

    /// Cheap change token for the stored vectors of one model: row count and
    /// the newest write. A cached matrix is stale when either differs.
    pub fn embedding_fingerprint(&self, model: &str) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(indexed_at), 0)
             FROM post_embeddings WHERE model = ?1",
            params![model],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Rank bookmarks by dot product against a query vector.
    ///
    /// This is the brute-force path the proposal measured at a few
    /// milliseconds for 11.8k posts; an ANN index is a later concern.
    pub fn vector_search(
        &self,
        model: &str,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f32)>> {
        if limit == 0 || query.is_empty() {
            return Ok(Vec::new());
        }
        let mut normalized = query.to_vec();
        if !vectors::normalize(&mut normalized) {
            return Err(Error::Other(
                "query embedding is empty, zero or non-finite".into(),
            ));
        }
        let mut scored = Vec::new();
        for (id, stored) in self.load_embeddings(model)? {
            if let Some(score) = vectors::dot(&normalized, &stored) {
                scored.push((id, score));
            }
        }
        scored.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        scored.truncate(limit);
        Ok(scored)
    }

    /// Bookmark ids for the current search grammar, in bm25 order.
    pub fn keyword_ids(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        if query.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let expression = Self::prepare_fts_query(query);
        if expression.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = self.conn.prepare(
            r#"SELECT b.id
               FROM bookmarks b
               JOIN bookmarks_search_docs fc ON fc.bookmark_id = b.id
               JOIN bookmarks_fts fts ON fts.rowid = fc.rowid
               WHERE bookmarks_fts MATCH ?1
               ORDER BY bm25(bookmarks_fts), b.tweeted_at DESC, b.id DESC
               LIMIT ?2"#,
        )?;
        let ids = statement
            .query_map(params![expression, limit as i64], |row| row.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    /// Hydrated bookmarks for a ranked id list, preserving that order.
    pub fn bookmarks_by_ids(&self, ids: &[String]) -> Result<Vec<crate::models::Bookmark>> {
        let mut bookmarks = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(bookmark) = self.get_bookmark(id)? {
                bookmarks.push(bookmark);
            }
        }
        Ok(bookmarks)
    }

    /// Fuse the keyword ranking and the vector ranking with RRF.
    ///
    /// Both sides are taken over the same archive; facet filters are the
    /// caller's responsibility until the desktop UI adopts this path.
    pub fn hybrid_search(
        &self,
        query: &str,
        model: &str,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<String>> {
        Ok(self
            .hybrid_search_scored(query, model, query_vector, limit)?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// The fused ranking with its RRF scores, for callers that show them.
    pub fn hybrid_search_scored(
        &self,
        query: &str,
        model: &str,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f32)>> {
        let keyword = self.keyword_ids(query, HYBRID_CANDIDATES)?;
        let semantic: Vec<String> = self
            .vector_search(model, query_vector, HYBRID_CANDIDATES)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        Ok(vectors::reciprocal_rank_fusion_weighted(
            &keyword,
            &semantic,
            RRF_RANK_CONSTANT,
            1.0,
            SEMANTIC_WEIGHT,
            limit,
        ))
    }

    /// Drop every vector (for example after a model change) and queue the whole
    /// archive for re-embedding. Returns the number of bookmarks queued.
    pub fn reset_embeddings(&self) -> Result<usize> {
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute("DELETE FROM post_embeddings", [])?;
        let queued = transaction.execute(
            "INSERT OR REPLACE INTO embedding_queue (bookmark_id, queued_at)
             SELECT id, CAST(strftime('%s', 'now') AS INTEGER) FROM bookmarks",
            [],
        )?;
        transaction.commit()?;
        Ok(queued)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Bookmark, BookmarkBuilder};
    use chrono::{TimeZone, Utc};

    fn bookmark(content: &str) -> Bookmark {
        BookmarkBuilder::new()
            .tweet_url(format!("https://x.com/semantic/status/{}", content.len()))
            .content(content.to_string())
            .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 12, 0, 0).unwrap())
            .author_handle("semantic")
            .author_name("Semantic")
            .build()
            .unwrap()
    }

    fn fixture() -> (Database, Vec<String>) {
        let db = Database::open_memory().unwrap();
        let bookmarks = vec![
            bookmark("Rust memory layout notes"),
            bookmark("Editorial layouts for a magazine"),
            bookmark("Film photography notes"),
        ];
        let ids: Vec<String> = bookmarks
            .iter()
            .map(|bookmark| bookmark.id.clone())
            .collect();
        db.insert_bookmarks(&bookmarks).unwrap();
        (db, ids)
    }

    #[test]
    fn bookmark_writes_feed_the_queue() {
        let (db, ids) = fixture();
        assert_eq!(db.pending_embedding_count().unwrap(), 3);
        assert_eq!(db.pending_embeddings(2).unwrap().len(), 2);

        db.store_embedding(&ids[0], "m1", &[1.0, 0.0]).unwrap();
        assert_eq!(db.embedding_count("m1").unwrap(), 1);
        assert_eq!(db.pending_embedding_count().unwrap(), 2);

        // Updating indexed text queues the bookmark again.
        db.conn
            .execute(
                "UPDATE bookmarks SET content = 'Rust memory layout notes, revised' WHERE id = ?1",
                params![ids[0]],
            )
            .unwrap();
        assert_eq!(db.pending_embedding_count().unwrap(), 3);
    }

    #[test]
    fn deleting_a_bookmark_cascades_to_vectors_and_queue() {
        let (db, ids) = fixture();
        db.store_embedding(&ids[0], "m1", &[1.0, 0.0]).unwrap();
        db.conn
            .execute("DELETE FROM bookmarks WHERE id = ?1", params![ids[0]])
            .unwrap();
        assert_eq!(db.embedding_count("m1").unwrap(), 0);
        assert_eq!(db.pending_embedding_count().unwrap(), 2);
    }

    #[test]
    fn vector_search_ranks_by_cosine() {
        let (db, ids) = fixture();
        db.store_embedding(&ids[0], "m1", &[1.0, 0.0]).unwrap();
        db.store_embedding(&ids[1], "m1", &[0.8, 0.6]).unwrap();
        db.store_embedding(&ids[2], "m1", &[0.0, 1.0]).unwrap();

        let hits = db.vector_search("m1", &[2.0, 0.0], 3).unwrap();
        let order: Vec<&str> = hits.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            order,
            vec![ids[0].as_str(), ids[1].as_str(), ids[2].as_str()]
        );
        assert!(hits[0].1 > hits[1].1 && hits[1].1 > hits[2].1);

        // A different model name is a different embedding space.
        assert!(db.vector_search("m2", &[1.0, 0.0], 3).unwrap().is_empty());
    }

    #[test]
    fn hybrid_search_keeps_both_sides() {
        let (db, ids) = fixture();
        db.store_embedding(&ids[0], "m1", &[1.0, 0.0]).unwrap();
        db.store_embedding(&ids[1], "m1", &[0.9, 0.1]).unwrap();
        db.store_embedding(&ids[2], "m1", &[0.0, 1.0]).unwrap();

        // The keyword side only matches the photography post; the vector side
        // prefers the first and second posts.
        let ranked = db
            .hybrid_search("photography", "m1", &[1.0, 0.0], 3)
            .unwrap();
        assert_eq!(ranked.len(), 3);
        assert!(ranked.contains(&ids[2]), "keyword hit survives fusion");
        assert!(ranked.contains(&ids[0]), "vector hit survives fusion");
    }

    #[test]
    fn broken_vectors_are_rejected() {
        let (db, ids) = fixture();
        assert!(db.store_embedding(&ids[0], "m1", &[]).is_err());
        assert!(db.store_embedding(&ids[0], "m1", &[0.0, 0.0]).is_err());
        assert!(db.store_embedding(&ids[0], "m1", &[f32::NAN, 1.0]).is_err());
        assert!(db.store_embedding(&ids[0], "", &[1.0, 0.0]).is_err());
        assert!(db.vector_search("m1", &[0.0, 0.0], 3).is_err());
    }

    #[test]
    fn reset_drops_vectors_and_queues_everything() {
        let (db, ids) = fixture();
        db.store_embedding(&ids[0], "m1", &[1.0, 0.0]).unwrap();
        db.store_embedding(&ids[1], "m1", &[1.0, 0.0]).unwrap();
        let queued = db.reset_embeddings().unwrap();
        assert_eq!(queued, 3);
        assert_eq!(db.embedding_count("m1").unwrap(), 0);
        assert_eq!(db.pending_embedding_count().unwrap(), 3);
    }

    #[test]
    fn empty_keyword_translation_skips_the_fts_match() {
        let (db, ids) = fixture();
        db.store_embedding(&ids[0], "m1", &[1.0, 0.0]).unwrap();
        for query in ["\"", "AND", "OR"] {
            assert!(db.keyword_ids(query, 10).unwrap().is_empty());
            let ranked = db.hybrid_search(query, "m1", &[1.0, 0.0], 3).unwrap();
            assert_eq!(ranked, vec![ids[0].clone()]);
        }
    }
}
