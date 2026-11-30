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
use eterea_core::{
    BookmarkQuery, DEFAULT_MODEL, HYBRID_CANDIDATES, RRF_RANK_CONSTANT, SEMANTIC_WEIGHT,
};
use eterea_logic::semantic::{rank_rows, reciprocal_rank_fusion_weighted};
use std::path::PathBuf;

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

impl AppServices {
    fn vector_cache(&self) -> Result<std::sync::MutexGuard<'_, Option<VectorCache>>> {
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

        let vector = {
            let guard = self.embedder()?;
            let embedder = guard
                .as_ref()
                .ok_or_else(|| anyhow!("semantic embedder unavailable"))?;
            embedder.embed_query(text)?
        };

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
        let wanted = query.offset.saturating_add(query.limit);
        let fused = reciprocal_rank_fusion_weighted(
            &keyword,
            &semantic,
            RRF_RANK_CONSTANT,
            1.0,
            SEMANTIC_WEIGHT,
            wanted,
        );
        let total = fused.len() as i64;
        let page_ids: Vec<String> = fused
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .map(|(id, _)| id)
            .collect();
        let items = self
            .db
            .bookmarks_by_ids(&page_ids)
            .context("failed to load hybrid results")?;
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
}
