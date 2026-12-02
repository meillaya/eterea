//! Semantic (hybrid) search over the local embedding index.
//!
//! Only compiled with the `semantic` feature. The model is loaded on the first
//! semantic query and cached for the process; the query is embedded, then the
//! keyword and vector rankings are fused in the backend. Filters other than a
//! text query are not part of the fusion yet, so a filtered feed falls back to
//! the normal keyword path.

use super::AppServices;
use crate::types::BookmarkPage;
use anyhow::{anyhow, bail, Context, Result};
use eterea_core::semantic_model::{default_model_paths, Embedder};
use eterea_core::siglip_model::{self, SiglipText, SIGLIP_MODEL_NAME};
use eterea_core::{
    BookmarkQuery, DEFAULT_MODEL, HYBRID_CANDIDATES, IMAGE_MIN_SIMILARITY, IMAGE_WEIGHT,
    RRF_RANK_CONSTANT, SEMANTIC_WEIGHT,
};
use eterea_logic::semantic::{rank_rows, reciprocal_rank_fusion_many};
use std::path::PathBuf;

/// Posts scanned for tag-neighbour suggestions before taking the closest.
pub(super) const NEIGHBOURS_SCANNED: usize = 64;
/// Neighbour posts whose tags are collected for one suggestion set.
pub(super) const NEIGHBOURS_TAKEN: usize = 32;
/// Absolute floor for a neighbour: below this the text index has nothing
/// meaningfully related to say (measured baseline, not a similarity judgment).
pub(super) const NEIGHBOUR_MIN_SIMILARITY: f32 = 0.70;
/// How far below the closest neighbour a post may sit and still contribute
/// tags. On the live archive the median closest neighbour scores 0.814 and the
/// median 32nd scores 0.762, so a 0.05 window keeps the tight half of the
/// neighbour set and always keeps the closest one. A fixed absolute threshold
/// cannot do that: the corpus baseline is high and compressed (see the ignored
/// `neighbour_similarity_profile` harness).
pub(super) const NEIGHBOUR_SCORE_MARGIN: f32 = 0.05;

/// Decoded vectors held in memory between queries.
///
/// The fingerprint is `(rows, newest indexed_at)` from SQLite; a re-index or a
/// delete changes it and the matrix is reloaded on the next query.
pub(super) struct VectorCache {
    fingerprint: (i64, i64),
    ids: Vec<String>,
    data: Vec<f32>,
    dim: usize,
}

/// Decoded image vectors, keyed by media row and carrying the post that owns
/// it. A scan ranks media first and then collapses to one entry per post.
pub(super) struct MediaVectorCache {
    fingerprint: (i64, i64),
    /// Media row each vector belongs to, for tile-level filtering.
    media_ids: Vec<i64>,
    bookmarks: Vec<String>,
    data: Vec<f32>,
    dim: usize,
}

impl AppServices {
    pub(super) fn vector_cache(&self) -> Result<std::sync::MutexGuard<'_, Option<VectorCache>>> {
        let fingerprint = self
            .db
            .embedding_fingerprint(DEFAULT_MODEL)
            .context("failed to read the semantic index fingerprint")?;
        let mut guard = self
            .vector_cache
            .lock()
            .map_err(|_| anyhow!("semantic vector cache lock poisoned"))?;
        let stale = guard
            .as_ref()
            .is_none_or(|cache| cache.fingerprint != fingerprint);
        if stale {
            let loaded = self
                .db
                .load_embeddings(DEFAULT_MODEL)
                .context("failed to load semantic vectors")?;
            let dim = loaded.first().map_or(0, |(_, vector)| vector.len());
            let mut ids = Vec::with_capacity(loaded.len());
            let mut data = Vec::with_capacity(loaded.len() * dim);
            for (id, vector) in loaded {
                if vector.len() != dim {
                    continue;
                }
                ids.push(id);
                data.extend_from_slice(&vector);
            }
            *guard = Some(VectorCache {
                fingerprint,
                ids,
                data,
                dim,
            });
        }
        Ok(guard)
    }

    /// The SigLIP text tower, loaded on the first image query.
    ///
    /// An archive without the export still searches: a missing model leaves
    /// `None` and every query then skips the image list instead of failing the
    /// feed.
    fn siglip(&self) -> Result<Option<std::sync::MutexGuard<'_, Option<SiglipText>>>> {
        let mut guard = self
            .siglip
            .lock()
            .map_err(|_| anyhow!("siglip model lock poisoned"))?;
        if guard.is_none() {
            let dir = std::env::var_os("ETEREA_SIGLIP_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(siglip_model::default_model_dir);
            let (model, tokenizer) = (
                std::env::var_os("ETEREA_SIGLIP_TEXT_MODEL")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| dir.join("text_model_int8.onnx")),
                std::env::var_os("ETEREA_SIGLIP_TOKENIZER")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| dir.join("tokenizer.json")),
            );
            if !model.exists() || !tokenizer.exists() {
                return Ok(None);
            }
            *guard = Some(SiglipText::load(&model, &tokenizer).with_context(|| {
                format!("failed to load the SigLIP text model {}", model.display())
            })?);
        }
        Ok(Some(guard))
    }

    fn media_vector_cache(&self) -> Result<std::sync::MutexGuard<'_, Option<MediaVectorCache>>> {
        let fingerprint = self
            .db
            .media_embedding_fingerprint(SIGLIP_MODEL_NAME)
            .context("failed to read the image index fingerprint")?;
        let mut guard = self
            .media_vectors
            .lock()
            .map_err(|_| anyhow!("image vector cache lock poisoned"))?;
        let stale = guard
            .as_ref()
            .is_none_or(|cache| cache.fingerprint != fingerprint);
        if stale {
            let loaded = self
                .db
                .load_media_embeddings(SIGLIP_MODEL_NAME)
                .context("failed to load image vectors")?;
            let dim = loaded.first().map_or(0, |row| row.vector.len());
            let mut media_ids = Vec::with_capacity(loaded.len());
            let mut bookmarks = Vec::with_capacity(loaded.len());
            let mut data = Vec::with_capacity(loaded.len() * dim);
            for row in loaded {
                if row.vector.len() != dim {
                    continue;
                }
                media_ids.push(row.media_id);
                bookmarks.push(row.bookmark_id);
                data.extend_from_slice(&row.vector);
            }
            *guard = Some(MediaVectorCache {
                fingerprint,
                media_ids,
                bookmarks,
                data,
                dim,
            });
        }
        Ok(guard)
    }

    /// Posts whose images match the query, best first. Empty when the image
    /// export or the index is absent; image search is additive, never a reason
    /// for the feed to fail.
    fn image_ids(&self, text: &str) -> Result<Vec<String>> {
        let vector = {
            let Some(guard) = self.siglip()? else {
                return Ok(Vec::new());
            };
            let Some(model) = guard.as_ref() else {
                return Ok(Vec::new());
            };
            model.embed_query(text)?
        };
        let cache = self.media_vector_cache()?;
        let Some(cache) = cache.as_ref() else {
            return Ok(Vec::new());
        };
        if cache.dim == 0 || cache.data.is_empty() {
            return Ok(Vec::new());
        }
        // Collapse media hits to their post, keeping each post's best rank.
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for (index, score) in rank_rows(
            &cache.data,
            cache.dim,
            &vector,
            HYBRID_CANDIDATES.saturating_mul(2),
        ) {
            // The measured noise tail: below this, an "image hit" is the
            // model's baseline, not evidence about the picture.
            if score < IMAGE_MIN_SIMILARITY {
                continue;
            }
            if !cache.bookmarks[index].is_empty() && seen.insert(cache.bookmarks[index].clone()) {
                ids.push(cache.bookmarks[index].clone());
                if ids.len() >= HYBRID_CANDIDATES {
                    break;
                }
            }
        }
        Ok(ids)
    }

    /// Media rows whose pictures match `text`, for the wall filter.
    ///
    /// Tile-level on purpose: the wall is a wall of images, so a matching post
    /// must not drag its other pictures in. The cutoff is relative to the top
    /// match, because SigLIP's scores are compressed on this corpus (related
    /// tops land at 0.13-0.16 and unrelated ones at 0.10-0.12): an absolute
    /// floor alone would keep hundreds of merely average tiles. The margin
    /// keeps a tight set around the best picture while still letting a broad
    /// query return everything in its score band.
    pub(crate) fn image_filter_ids(&self, text: &str, limit: usize) -> Result<Vec<i64>> {
        const FILTER_MARGIN: f32 = 0.03;
        let text = text.trim();
        if text.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let vector = {
            let Some(guard) = self.siglip()? else {
                return Ok(Vec::new());
            };
            let Some(model) = guard.as_ref() else {
                return Ok(Vec::new());
            };
            model.embed_query(text)?
        };
        let cache = self.media_vector_cache()?;
        let Some(cache) = cache.as_ref() else {
            return Ok(Vec::new());
        };
        if cache.dim == 0 || cache.data.is_empty() {
            return Ok(Vec::new());
        }
        let ranked = rank_rows(
            &cache.data,
            cache.dim,
            &vector,
            HYBRID_CANDIDATES.saturating_mul(4),
        );
        let Some((_, top)) = ranked.first() else {
            return Ok(Vec::new());
        };
        let cutoff = (top - FILTER_MARGIN).max(IMAGE_MIN_SIMILARITY + 0.01);
        let mut ids = Vec::new();
        for (index, score) in ranked {
            if score < cutoff {
                break;
            }
            let media_id = cache.media_ids[index];
            if media_id > 0 {
                ids.push(media_id);
                if ids.len() >= limit {
                    break;
                }
            }
        }
        Ok(ids)
    }

    /// Tags of the nearest posts in the text index, weighted by similarity.
    ///
    /// Used by the tag sheet's suggestions: the evidence is the archive's own
    /// labels, not a new model, so it costs one vector scan and no inference.
    pub(super) fn neighbour_tags(
        &self,
        bookmark_id: &str,
        known: &std::collections::HashSet<String>,
        limit: usize,
    ) -> Result<Vec<crate::types::SuggestedTag>> {
        let cache = self.vector_cache()?;
        let Some(cache) = cache.as_ref() else {
            return Ok(Vec::new());
        };
        let Some(position) = cache.ids.iter().position(|id| id == bookmark_id) else {
            return Ok(Vec::new());
        };
        if cache.dim == 0 {
            return Ok(Vec::new());
        }
        let row = &cache.data[position * cache.dim..(position + 1) * cache.dim];
        // Rank the post against its own index; the first hit is itself.
        let ranked: Vec<(usize, f32)> = rank_rows(&cache.data, cache.dim, row, NEIGHBOURS_SCANNED)
            .into_iter()
            .filter(|(index, _)| *index != position)
            .take(NEIGHBOURS_TAKEN)
            .collect();
        if ranked.is_empty() {
            return Ok(Vec::new());
        }
        // Only neighbours nearly as close as the closest one contribute tags:
        // the text index always has a "nearest" post, even when it is unrelated.
        let cutoff = (ranked[0].1 - NEIGHBOUR_SCORE_MARGIN).max(NEIGHBOUR_MIN_SIMILARITY);
        let ids: Vec<String> = ranked
            .iter()
            .map(|(index, _)| cache.ids[*index].clone())
            .collect();
        let tags = self
            .db
            .tags_for_bookmark_ids(&ids)
            .context("failed to read neighbour tags")?;
        let mut weights: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
        let mut display: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (index, score) in &ranked {
            let Some(post_tags) = tags.get(&cache.ids[*index]) else {
                continue;
            };
            if *score < cutoff {
                continue;
            }
            for tag in post_tags {
                let lower = tag.to_lowercase();
                if known.contains(&lower) {
                    continue;
                }
                *weights.entry(lower.clone()).or_insert(0.0) += *score;
                display.entry(lower).or_insert_with(|| tag.clone());
            }
        }
        let mut ranked_tags: Vec<crate::types::SuggestedTag> = weights
            .into_iter()
            .map(|(lower, weight)| crate::types::SuggestedTag {
                tag: display.remove(&lower).unwrap_or(lower),
                weight,
            })
            .collect();
        ranked_tags.sort_by(|left, right| {
            right
                .weight
                .partial_cmp(&left.weight)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.tag.cmp(&right.tag))
        });
        ranked_tags.truncate(limit);
        Ok(ranked_tags)
    }

    fn embedder(&self) -> Result<std::sync::MutexGuard<'_, Option<Embedder>>> {
        let mut guard = self
            .embedder
            .lock()
            .map_err(|_| anyhow!("semantic embedder lock poisoned"))?;
        if guard.is_none() {
            let (default_model, default_tokenizer) = default_model_paths();
            let model = std::env::var_os("ETEREA_EMBED_MODEL")
                .map(PathBuf::from)
                .unwrap_or(default_model);
            let tokenizer = std::env::var_os("ETEREA_EMBED_TOKENIZER")
                .map(PathBuf::from)
                .unwrap_or(default_tokenizer);
            if !model.exists() {
                bail!(
                    "semantic model not found at {} (set ETEREA_EMBED_MODEL or download onnx-community/embeddinggemma-2-ONNX)",
                    model.display()
                );
            }
            if !tokenizer.exists() {
                bail!(
                    "semantic tokenizer not found at {} (set ETEREA_EMBED_TOKENIZER)",
                    tokenizer.display()
                );
            }
            *guard =
                Some(Embedder::load(&model, &tokenizer).with_context(|| {
                    format!("failed to load semantic model {}", model.display())
                })?);
        }
        Ok(guard)
    }

    /// Hybrid keyword + vector page for a text query.
    ///
    /// Fusion currently runs over the top 200 candidates from each side, so the
    /// reported total is capped there; the plain keyword path has the exact
    /// total and remains the default.
    pub fn semantic_page(&self, query: &BookmarkQuery) -> Result<BookmarkPage> {
        let text = query.query.as_deref().unwrap_or("").trim();
        let has_other_filters = query.tag.is_some()
            || !query.tags.is_empty()
            || query.author.is_some()
            || query.from_date.is_some()
            || query.to_date.is_some()
            || query.favorites_only
            || query.unread_only
            || query.has_media.is_some();
        if text.is_empty() || has_other_filters {
            return self.query_bookmarks(query);
        }

        let debug = std::env::var_os("ETEREA_SEARCH_DEBUG").is_some();
        if debug {
            eprintln!("semantic: embedder load");
        }
        let vector = {
            let guard = self.embedder()?;
            if debug {
                eprintln!("semantic: embedder ready");
            }
            let embedder = guard
                .as_ref()
                .ok_or_else(|| anyhow!("semantic embedder unavailable"))?;
            embedder.embed_query(text)?
        };
        if debug {
            eprintln!("semantic: query embedded");
        }

        let (keyword, semantic) = {
            let cache = self.vector_cache()?;
            let cache = cache
                .as_ref()
                .ok_or_else(|| anyhow!("semantic vector cache unavailable"))?;
            let semantic: Vec<String> =
                rank_rows(&cache.data, cache.dim, &vector, HYBRID_CANDIDATES)
                    .into_iter()
                    .map(|(index, _)| cache.ids[index].clone())
                    .collect();
            let keyword = self
                .db
                .keyword_ids(text, HYBRID_CANDIDATES)
                .context("failed to run keyword search")?;
            (keyword, semantic)
        };
        // The image ranking is the third list: a post whose media matches the
        // query joins the same fusion. A missing model or an unindexed archive
        // contributes nothing and leaves the two-sided ranking intact.
        if debug {
            eprintln!("semantic: ranking images");
        }
        let images = self.image_ids(text).unwrap_or_default();
        if debug {
            eprintln!("semantic: images ranked {}", images.len());
        }
        let wanted = query.offset.saturating_add(query.limit);
        let fused = reciprocal_rank_fusion_many(
            &[
                (&keyword, 1.0),
                (&semantic, SEMANTIC_WEIGHT),
                (&images, IMAGE_WEIGHT),
            ],
            RRF_RANK_CONSTANT,
            wanted,
        );
        let total = fused.len() as i64;
        let page_ids: Vec<String> = fused
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .map(|(id, _)| id)
            .collect();
        let mut items = self
            .db
            .bookmarks_by_ids(&page_ids)
            .context("failed to load hybrid results")?;
        // Which page entries rank ahead of both text lists: the image list is
        // the strongest evidence the card has, so it says so. A post the text
        // lists also place higher is a text match, not an image one, even when
        // the image list contains it somewhere.
        let rank = |list: &[String], id: &str| list.iter().position(|candidate| candidate == id);
        for item in &mut items {
            if let Some(image) = rank(&images, &item.id) {
                let ahead_of = |other: Option<usize>| other.is_none_or(|other| image < other);
                item.matched_by_image =
                    ahead_of(rank(&keyword, &item.id)) && ahead_of(rank(&semantic, &item.id));
            }
        }
        Ok(BookmarkPage::new(items, total, query.offset, query.limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use eterea_core::BookmarkBuilder;

    fn bookmark(id: &str, content: &str) -> eterea_core::Bookmark {
        BookmarkBuilder::new()
            .tweet_url(format!("https://x.com/semantic/status/{id}"))
            .content(content.to_string())
            .tweeted_at(Utc::now())
            .author_handle("semantic")
            .author_name("Semantic")
            .build()
            .unwrap()
    }

    #[test]
    fn vector_cache_reloads_when_the_index_changes() {
        let services = AppServices::open_memory().unwrap();
        let bookmarks = vec![
            bookmark("1", "first semantic row"),
            bookmark("2", "second semantic row"),
        ];
        services.db.insert_bookmarks(&bookmarks).unwrap();
        services
            .db
            .store_embedding(&bookmarks[0].id, DEFAULT_MODEL, &[1.0, 0.0])
            .unwrap();

        {
            let cache = services.vector_cache().unwrap();
            let cache = cache.as_ref().unwrap();
            assert_eq!(cache.ids.len(), 1);
            assert_eq!(cache.dim, 2);
        }

        // A new vector changes the fingerprint, so the next query reloads.
        services
            .db
            .store_embedding(&bookmarks[1].id, DEFAULT_MODEL, &[0.0, 1.0])
            .unwrap();
        {
            let cache = services.vector_cache().unwrap();
            let cache = cache.as_ref().unwrap();
            assert_eq!(cache.ids.len(), 2);
            assert_eq!(cache.data.len(), 4);
        }
    }

    /// Ignored by default: needs the ONNX model. Run with
    /// `ETEREA_EMBED_MODEL` and `ETEREA_EMBED_TOKENIZER` pointing at the files.
    #[test]
    #[ignore = "needs the ONNX model and tokenizer"]
    fn semantic_page_ranks_the_matching_post() {
        let services = AppServices::open_memory().unwrap();
        let bookmarks = vec![
            bookmark("1", "A thread about learning to cook risotto at home."),
            bookmark("2", "Rust memory layout and ownership explained."),
        ];
        services.db.insert_bookmarks(&bookmarks).unwrap();
        let documents: Vec<String> = bookmarks.iter().map(|b| b.content.clone()).collect();
        {
            let guard = services.embedder().unwrap();
            let embedder = guard.as_ref().unwrap();
            let vectors = embedder.embed_documents(&documents).unwrap();
            for (bookmark, vector) in bookmarks.iter().zip(vectors.iter()) {
                services
                    .db
                    .store_embedding(&bookmark.id, DEFAULT_MODEL, vector)
                    .unwrap();
            }
        }

        let page = services
            .semantic_page(&BookmarkQuery {
                query: Some("how do I cook risotto".to_string()),
                limit: 2,
                ..BookmarkQuery::default()
            })
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(
            page.items[0].content,
            "A thread about learning to cook risotto at home."
        );
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::time::Instant;

    /// Ignored by default: needs both exports. Run with the EmbeddingGemma
    /// paths in `ETEREA_EMBED_MODEL`/`ETEREA_EMBED_TOKENIZER` and the SigLIP
    /// export in `ETEREA_SIGLIP_DIR`.
    #[test]
    #[ignore = "needs the EmbeddingGemma and SigLIP models"]
    fn semantic_page_adds_posts_whose_image_matches_even_when_no_word_does() {
        use eterea_core::siglip_model::{SiglipVision, SIGLIP_IMAGE_SIDE, SIGLIP_MODEL_NAME};
        use eterea_core::{Media, MediaType};

        use chrono::Utc;
        use eterea_core::BookmarkBuilder;

        let Some(dir) = std::env::var_os("ETEREA_SIGLIP_DIR").map(PathBuf::from) else {
            return;
        };
        let services = AppServices::open_memory().unwrap();
        let text_post = BookmarkBuilder::new()
            .tweet_url("https://x.com/semantic/status/1".to_string())
            .content("Rust memory layout and ownership explained.".to_string())
            .tweeted_at(Utc::now())
            .author_handle("semantic")
            .author_name("Semantic")
            .build()
            .unwrap();
        let image_post = BookmarkBuilder::new()
            .tweet_url("https://x.com/semantic/status/2".to_string())
            .content("Studio lighting reference for the film.".to_string())
            .tweeted_at(Utc::now())
            .author_handle("semantic")
            .author_name("Semantic")
            .add_media_metadata(
                Media::new(
                    "https://pbs.twimg.com/media/redsquare.jpg".to_string(),
                    MediaType::Image,
                )
                .with_dimensions(Some(224), Some(224)),
            )
            .build()
            .unwrap();
        services
            .db
            .insert_bookmarks(&[text_post, image_post.clone()])
            .unwrap();

        // The post's image is a red square with a pale block; index it with the
        // same vision tower the CLI pass uses.
        let pending = services.db.pending_media_embeddings(10).unwrap();
        assert_eq!(pending.len(), 1);
        let side = SIGLIP_IMAGE_SIDE as usize;
        let mut pixels = Vec::with_capacity(side * side * 3);
        for y in 0..side {
            for x in 0..side {
                let inside =
                    (side / 3..side * 2 / 3).contains(&x) && (side / 3..side * 2 / 3).contains(&y);
                let color: [u8; 3] = if inside {
                    [250, 250, 250]
                } else {
                    [220, 30, 30]
                };
                pixels.extend(color.iter().map(|value| f32::from(*value) / 255.0));
            }
        }
        let vision = SiglipVision::load(&dir.join("vision_model_int8.onnx")).unwrap();
        let vector = vision.embed_image(&pixels).unwrap();
        services
            .db
            .store_media_embedding(pending[0].media_id, SIGLIP_MODEL_NAME, &vector)
            .unwrap();

        // Neither post mentions red or a square: only the image list can
        // surface the film post.
        let page = services
            .semantic_page(&BookmarkQuery {
                query: Some("a red square".to_string()),
                limit: 2,
                ..BookmarkQuery::default()
            })
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, image_post.id);
        assert!(
            page.items[0].matched_by_image,
            "the card must know its only evidence was the picture"
        );
    }

    /// Ignored by default: needs the model and a copy of an archive that
    /// already has vectors. Set `ETEREA_SEMANTIC_DB` to the copy.
    #[test]
    #[ignore = "needs the ONNX model and a populated archive copy"]
    fn second_semantic_query_uses_the_vector_cache() {
        let Ok(path) = std::env::var("ETEREA_SEMANTIC_DB") else {
            return;
        };
        let services = AppServices::open(std::path::Path::new(&path)).unwrap();
        let query = BookmarkQuery {
            query: Some("how to learn japanese".to_string()),
            limit: 10,
            ..BookmarkQuery::default()
        };

        let started = Instant::now();
        let first = services.semantic_page(&query).unwrap();
        let first_ms = started.elapsed().as_secs_f64() * 1000.0;

        let started = Instant::now();
        let second = services.semantic_page(&query).unwrap();
        let second_ms = started.elapsed().as_secs_f64() * 1000.0;

        println!("first {first_ms:.1} ms, second {second_ms:.1} ms");
        assert_eq!(first.items.len(), second.items.len());
        assert!(
            second_ms < first_ms / 2.0,
            "cache did not skip the vector load: first {first_ms:.1} ms, second {second_ms:.1} ms"
        );
    }

    /// Calibration harness for the tag-suggestion neighbour window. Prints the
    /// similarity percentiles of the 1st, 8th and 32nd text-index neighbour on
    /// a deterministic sample of posts, so `NEIGHBOUR_MIN_SIMILARITY` is a
    /// measured setting rather than a guess.
    ///
    /// Ignored by default: needs a populated archive copy. Set
    /// `ETEREA_SEMANTIC_DB` to the copy and run with `--nocapture`.
    #[test]
    #[ignore = "needs a populated archive copy (ETEREA_SEMANTIC_DB)"]
    fn neighbour_similarity_profile() {
        fn summarize(name: &str, values: &mut [f32]) {
            if values.is_empty() {
                return;
            }
            values.sort_by(|left, right| left.partial_cmp(right).unwrap());
            let at = |fraction: f64| {
                let index = ((values.len() - 1) as f64 * fraction).round() as usize;
                values[index]
            };
            println!(
                "{name}: n={} p10={:.3} p25={:.3} p50={:.3} p75={:.3} p90={:.3}",
                values.len(),
                at(0.10),
                at(0.25),
                at(0.50),
                at(0.75),
                at(0.90)
            );
        }

        let Ok(path) = std::env::var("ETEREA_SEMANTIC_DB") else {
            return;
        };
        let services = AppServices::open(std::path::Path::new(&path)).unwrap();
        let guard = services.vector_cache().unwrap();
        let Some(cache) = guard.as_ref() else {
            return;
        };
        if cache.dim == 0 || cache.ids.len() < 64 {
            return;
        }
        let step = (cache.ids.len() / 64).max(1);
        let mut first = Vec::new();
        let mut eighth = Vec::new();
        let mut thirty_second = Vec::new();
        for position in (0..cache.ids.len()).step_by(step) {
            let row = &cache.data[position * cache.dim..(position + 1) * cache.dim];
            let ranked: Vec<(usize, f32)> =
                rank_rows(&cache.data, cache.dim, row, NEIGHBOURS_SCANNED)
                    .into_iter()
                    .filter(|(index, _)| *index != position)
                    .take(NEIGHBOURS_TAKEN)
                    .collect();
            if ranked.len() < NEIGHBOURS_TAKEN {
                continue;
            }
            first.push(ranked[0].1);
            eighth.push(ranked[7].1);
            thirty_second.push(ranked[NEIGHBOURS_TAKEN - 1].1);
        }
        println!("text neighbours over {} sampled posts", first.len());
        summarize("rank 1", &mut first);
        summarize("rank 8", &mut eighth);
        summarize(&format!("rank {NEIGHBOURS_TAKEN}"), &mut thirty_second);
    }
}

#[cfg(test)]
mod image_only_scan {
    use super::*;

    /// Ignored by default: shows, on a real archive, where the page's top
    /// results come from. Run with
    /// `ETEREA_SCAN_DB=path/to/bookmarks.db cargo test -p eterea-app
    /// --features semantic report_image_only_queries -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a real archive and both installed models"]
    fn report_image_only_queries() {
        let Some(path) = std::env::var_os("ETEREA_SCAN_DB") else {
            return;
        };
        let services = AppServices::open(std::path::Path::new(&path)).expect("archive");
        let queries = [
            "a photograph of a city at night",
            "a book cover with a red maze",
            "a mushroom",
            "a typography poster",
            "a screenshot of code with green text",
            "a photo of a mushroom on the forest floor",
            "a poster with big red letters",
            "a painting of a woman in blue",
            "a photograph of a cat",
            "a diagram",
        ];
        for query in queries {
            let images = services.image_ids(query).unwrap_or_default();
            let keyword = services
                .db
                .keyword_ids(query, HYBRID_CANDIDATES)
                .unwrap_or_default();
            let vector = {
                let guard = services.embedder().expect("embedder guard");
                guard
                    .as_ref()
                    .expect("embedder")
                    .embed_query(query)
                    .expect("query embedding")
            };
            let semantic: Vec<String> = {
                let cache = services.vector_cache().expect("vector cache");
                let cache = cache.as_ref().expect("vectors");
                rank_rows(&cache.data, cache.dim, &vector, HYBRID_CANDIDATES)
                    .into_iter()
                    .map(|(index, _)| cache.ids[index].clone())
                    .collect()
            };
            let page = services
                .semantic_page(&BookmarkQuery {
                    query: Some(query.to_string()),
                    limit: 48,
                    ..BookmarkQuery::default()
                })
                .expect("page");
            let rank =
                |list: &[String], id: &str| list.iter().position(|candidate| candidate == id);
            let mut dominant = 0usize;
            let mut examples = Vec::new();
            for item in &page.items {
                let image = rank(&images, &item.id);
                let text = rank(&semantic, &item.id);
                let keyword_rank = rank(&keyword, &item.id);
                let Some(image) = image else {
                    continue;
                };
                let ahead = |other: Option<usize>| other.is_none_or(|other| image < other);
                if ahead(text) && ahead(keyword_rank) {
                    dominant += 1;
                    if examples.len() < 3 {
                        examples.push(format!(
                            "i{} t{} k{} {} {}",
                            image + 1,
                            text.map(|v| v as i64 + 1).unwrap_or(0),
                            keyword_rank.map(|v| v as i64 + 1).unwrap_or(0),
                            item.author_handle,
                            item.content.chars().take(30).collect::<String>()
                        ));
                    }
                }
            }
            eprintln!(
                "{query}: keyword={} text={} images={} page={} image-ahead={dominant} {examples:?}",
                keyword.len(),
                semantic.len(),
                images.len(),
                page.items.len()
            );
        }
    }
}
