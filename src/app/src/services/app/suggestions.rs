//! Tag curation beyond one post: the hashtag→tag bridge and suggestions.
//!
//! The bridge is deterministic and additive: every hashtag a post's body
//! mentions becomes a tag on that post, matched case-insensitively against the
//! archive's existing tags. Suggestions are evidence shown to the reader, never
//! applied automatically: rule candidates (untagged mentions) come first, then
//! the tags carried by the posts most similar to this one in the text index.

use super::AppServices;
use crate::types::SuggestedTags;
use anyhow::{bail, Context, Result};
use eterea_core::HashtagBridgeReport;
use std::collections::HashSet;

impl AppServices {
    /// Add missing body hashtags as tags across the whole archive.
    pub fn sync_hashtags(&self) -> Result<HashtagBridgeReport> {
        self.db
            .apply_hashtag_bridge()
            .context("failed to bridge hashtags into tags")
    }

    /// What the tag sheet should offer for one post.
    pub fn tag_suggestions_for(&self, bookmark_id: &str) -> Result<SuggestedTags> {
        let Some((content, current)) = self
            .db
            .bookmark_tag_context(bookmark_id)
            .context("failed to read the post's tags")?
        else {
            bail!("post {bookmark_id} is not in the archive");
        };
        let known: HashSet<String> = current.iter().map(|tag| tag.to_lowercase()).collect();
        let rules: Vec<String> = eterea_logic::hashtags::hashtags_in_text(&content)
            .into_iter()
            .filter(|tag| !known.contains(tag))
            .collect();
        let neighbours = self
            .neighbour_tags(bookmark_id, &known, 4)
            .unwrap_or_default();
        Ok(SuggestedTags { rules, neighbours })
    }

    /// Without the semantic feature there is no text index to rank; rules
    /// still work, neighbour suggestions are simply empty.
    #[cfg(not(feature = "semantic"))]
    fn neighbour_tags(
        &self,
        _bookmark_id: &str,
        _known: &HashSet<String>,
        _limit: usize,
    ) -> Result<Vec<crate::types::SuggestedTag>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::AppServices;
    use chrono::Utc;
    use eterea_core::BookmarkBuilder;

    fn bookmark(id: &str, content: &str, tags: &[&str]) -> eterea_core::Bookmark {
        let mut builder = BookmarkBuilder::new()
            .tweet_url(format!("https://x.com/suggest/status/{id}"))
            .content(content.to_string())
            .tweeted_at(Utc::now())
            .author_handle("suggest")
            .author_name("Suggest");
        for tag in tags {
            builder = builder.add_tag(*tag);
        }
        builder.build().unwrap()
    }

    #[test]
    fn rules_offer_untagged_hashtags_and_never_repeat_a_tag() {
        let services = AppServices::open_memory().unwrap();
        let post = bookmark("1", "notes on #RustLang and #systems", &["systems"]);
        services
            .db
            .insert_bookmarks(std::slice::from_ref(&post))
            .unwrap();
        let suggestions = services.tag_suggestions_for(&post.id).unwrap();
        assert_eq!(suggestions.rules, vec!["rustlang".to_string()]);
        assert!(suggestions.neighbours.is_empty());

        // A post that is not in the archive is an error, not an empty set.
        assert!(services.tag_suggestions_for("missing").is_err());
    }

    #[cfg(feature = "semantic")]
    #[test]
    fn neighbour_suggestions_come_from_similar_tagged_posts_only() {
        use eterea_core::DEFAULT_MODEL;

        let services = AppServices::open_memory().unwrap();
        let target = bookmark("target", "risotto notes", &[]);
        let near = bookmark("near", "risotto recipe", &["cooking"]);
        let far = bookmark("far", "rust memory layout", &["systems"]);
        services
            .db
            .insert_bookmarks(&[target.clone(), near.clone(), far.clone()])
            .unwrap();
        // A three-dimensional stand-in for the text model's index.
        services
            .db
            .store_embedding(&target.id, DEFAULT_MODEL, &[1.0, 0.0, 0.0])
            .unwrap();
        services
            .db
            .store_embedding(&near.id, DEFAULT_MODEL, &[0.95, 0.3, 0.0])
            .unwrap();
        services
            .db
            .store_embedding(&far.id, DEFAULT_MODEL, &[0.0, 1.0, 0.0])
            .unwrap();

        let suggestions = services.tag_suggestions_for(&target.id).unwrap();
        let tags: Vec<&str> = suggestions
            .neighbours
            .iter()
            .map(|item| item.tag.as_str())
            .collect();
        assert!(tags.contains(&"cooking"), "{tags:?}");
        assert!(!tags.contains(&"systems"), "too far away: {tags:?}");
    }
}
