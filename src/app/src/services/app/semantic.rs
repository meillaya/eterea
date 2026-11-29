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
use eterea_core::{BookmarkQuery, DEFAULT_MODEL};
use std::path::PathBuf;

impl AppServices {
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

        let wanted = query.offset.saturating_add(query.limit);
        let ids = self
            .db
            .hybrid_search(text, DEFAULT_MODEL, &vector, wanted)
            .context("failed to run hybrid search")?;
        let total = ids.len() as i64;
        let page_ids: Vec<String> = ids
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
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
