//! Tag curation: rename/merge, prune unused tags, colour reset and suggestions.
//!
//! Tags are the only organization primitive in the archive, so duplicates are
//! permanent unless they can be merged. Renaming into an existing name merges
//! the two tags in one transaction (bookmark associations, persisted colour and
//! the FTS `tags_text` document all follow), and unused tags can be pruned.

use super::database::Database;
use super::like_pattern::prefix_like;
use crate::models::tag_key;
use crate::{Error, Result};
use rusqlite::params;

/// Outcome of a tag rename/merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRenameReport {
    pub tag: String,
    pub affected: usize,
    /// True when the destination tag already existed and the two were merged.
    pub merged: bool,
}

/// One existing tag with its usage count, for autocomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSuggestion {
    pub tag: String,
    pub count: i64,
}

/// One post whose body mentions hashtags its tags do not carry yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashtagBridgeItem {
    pub bookmark_id: String,
    pub missing: Vec<String>,
}

/// What one hashtag→tag bridge pass changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HashtagBridgeReport {
    /// Posts that gained at least one tag.
    pub posts: usize,
    /// New tag names created in the archive.
    pub tags_added: usize,
    /// New post/tag associations.
    pub links_added: usize,
}

impl Database {
    /// Rename one tag, merging into the destination when it already exists.
    pub fn rename_tag(&self, from: &str, to: &str) -> Result<TagRenameReport> {
        let from = from.trim().trim_start_matches('#').trim();
        let to = to.trim().trim_start_matches('#').trim();
        if from.is_empty() || to.is_empty() {
            return Err(Error::Other("a tag name cannot be empty".to_string()));
        }
        let report = TagRenameReport {
            tag: to.to_string(),
            affected: 0,
            merged: false,
        };
        if tag_key(from) == tag_key(to) {
            return Ok(report);
        }

        self.conn.execute("BEGIN IMMEDIATE", [])?;
        let result = (|| -> Result<TagRenameReport> {
            let old_key = tag_key(from);
            let new_key = tag_key(to);
            let old_id: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM tags WHERE name_key = ?1",
                    params![old_key],
                    |row| row.get(0),
                )
                .ok();
            let Some(old_id) = old_id else {
                return Ok(report);
            };
            let old_color = self.get_tag_color(from)?;
            let new_color = self.get_tag_color(to)?;
            let existing_new: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM tags WHERE name_key = ?1",
                    params![new_key],
                    |row| row.get(0),
                )
                .ok();
            let merged = existing_new.is_some();
            self.conn.execute(
                "INSERT OR IGNORE INTO tags (name, name_key) VALUES (?1, ?2)",
                params![to, tag_key(to)],
            )?;
            let new_id: i64 = self.conn.query_row(
                "SELECT id FROM tags WHERE name_key = ?1",
                params![new_key],
                |row| row.get(0),
            )?;
            self.conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS _eterea_tag_edit (id TEXT PRIMARY KEY);
                 DELETE FROM _eterea_tag_edit;",
            )?;
            self.conn.execute(
                "INSERT OR IGNORE INTO _eterea_tag_edit (id)
                 SELECT bookmark_id FROM bookmark_tags WHERE tag_id = ?1",
                params![old_id],
            )?;
            self.conn.execute(
                r#"INSERT OR IGNORE INTO bookmark_tags (bookmark_id, tag_id)
                   SELECT bookmark_id, ?2 FROM bookmark_tags WHERE tag_id = ?1"#,
                params![old_id, new_id],
            )?;
            self.conn.execute(
                "DELETE FROM bookmark_tags WHERE tag_id = ?1",
                params![old_id],
            )?;
            self.conn
                .execute("DELETE FROM tags WHERE id = ?1", params![old_id])?;
            // Carry the persisted colour to the new name unless it already has
            // one. Colours are matched through the Unicode-aware tag key, not
            // SQLite's ASCII-only NOCASE.
            if new_color.is_none() {
                if let Some(old_color) = old_color {
                    self.set_tag_color(to, &old_color.color)?;
                }
            }
            self.clear_tag_color(from)?;
            // Keep the FTS tags document in sync for every affected bookmark.
            self.conn.execute(
                r#"UPDATE bookmarks_search_docs
                   SET tags_text = COALESCE((
                       SELECT group_concat(name, ' ')
                       FROM (
                           SELECT t.name FROM bookmark_tags bt
                           JOIN tags t ON t.id = bt.tag_id
                           WHERE bt.bookmark_id = bookmarks_search_docs.bookmark_id
                           ORDER BY t.name
                       )
                   ), '')
                   WHERE bookmark_id IN (SELECT id FROM _eterea_tag_edit)"#,
                [],
            )?;
            let affected_ids: Vec<String> = {
                let mut statement = self.conn.prepare("SELECT id FROM _eterea_tag_edit")?;
                let rows = statement.query_map([], |row| row.get(0))?;
                rows.collect::<std::result::Result<Vec<String>, _>>()?
            };
            self.queue_embeddings(&affected_ids)?;
            self.refresh_stats_snapshot()?;
            Ok(TagRenameReport {
                tag: to.to_string(),
                affected: affected_ids.len(),
                merged,
            })
        })();

        match result {
            Ok(report) => {
                self.conn.execute("COMMIT", [])?;
                Ok(report)
            }
            Err(error) => {
                let _ = self.conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    /// How many tags no bookmark uses. The tag sheet shows this before it
    /// offers to prune, so the action states what it will remove.
    pub fn unused_tag_count(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM tags WHERE id NOT IN (SELECT DISTINCT tag_id FROM bookmark_tags)",
            [],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// Delete tags no bookmark uses, plus their stale colour overrides.
    pub fn prune_unused_tags(&self) -> Result<usize> {
        self.conn.execute("BEGIN IMMEDIATE", [])?;
        let result = (|| -> Result<usize> {
            let deleted = self.conn.execute(
                "DELETE FROM tags WHERE id NOT IN (SELECT DISTINCT tag_id FROM bookmark_tags)",
                [],
            )?;
            self.delete_orphan_tag_colors()?;
            self.refresh_stats_snapshot()?;
            Ok(deleted)
        })();
        match result {
            Ok(deleted) => {
                self.conn.execute("COMMIT", [])?;
                Ok(deleted)
            }
            Err(error) => {
                let _ = self.conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    /// Posts with hashtags in their body that are not tags yet, newest first.
    ///
    /// Read-only, so the Settings action and the CLI can report what a bridge
    /// pass would touch before it writes anything. Matching is
    /// case-insensitive, like the `tags.name` uniqueness rule.
    pub fn hashtag_bridge_plan(&self) -> Result<Vec<HashtagBridgeItem>> {
        let mut posts = self.conn.prepare(
            "SELECT id, content FROM bookmarks WHERE content <> '' ORDER BY tweeted_at DESC, id",
        )?;
        let mut current: std::collections::HashMap<String, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        let mut tags = self.conn.prepare(
            "SELECT bt.bookmark_id, t.name FROM bookmark_tags bt JOIN tags t ON t.id = bt.tag_id",
        )?;
        let rows = tags.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (bookmark_id, name) = row?;
            current
                .entry(bookmark_id)
                .or_default()
                .insert(tag_key(&name));
        }
        let mut plan = Vec::new();
        let rows = posts.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (bookmark_id, content) = row?;
            let known = current.get(&bookmark_id);
            let missing: Vec<String> = eterea_logic::hashtags::hashtags_in_text(&content)
                .into_iter()
                .filter(|tag| !known.is_some_and(|known| known.contains(tag)))
                .collect();
            if !missing.is_empty() {
                plan.push(HashtagBridgeItem {
                    bookmark_id,
                    missing,
                });
            }
        }
        Ok(plan)
    }

    /// Add every missing body hashtag as a tag, in one transaction.
    ///
    /// A hashtag that case-insensitively matches an existing tag links to that
    /// tag instead of creating a duplicate; the search document of every
    /// affected post is rebuilt so the new tags are searchable immediately.
    pub fn apply_hashtag_bridge(&self) -> Result<HashtagBridgeReport> {
        let plan = self.hashtag_bridge_plan()?;
        let mut report = HashtagBridgeReport::default();
        if plan.is_empty() {
            return Ok(report);
        }
        self.conn.execute("BEGIN IMMEDIATE", [])?;
        let result = (|| -> Result<HashtagBridgeReport> {
            self.conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS _eterea_tag_bridge (id TEXT PRIMARY KEY);
                 DELETE FROM _eterea_tag_bridge;",
            )?;
            for item in &plan {
                self.conn.execute(
                    "INSERT OR IGNORE INTO _eterea_tag_bridge (id) VALUES (?1)",
                    params![item.bookmark_id],
                )?;
                for tag in &item.missing {
                    let key = tag_key(tag);
                    let before: i64 = self.conn.query_row(
                        "SELECT COUNT(*) FROM tags WHERE name_key = ?1",
                        params![key],
                        |row| row.get(0),
                    )?;
                    self.conn.execute(
                        "INSERT OR IGNORE INTO tags (name, name_key) VALUES (?1, ?2)",
                        params![tag, key],
                    )?;
                    if before == 0 {
                        report.tags_added += 1;
                    }
                    let tag_id: i64 = self.conn.query_row(
                        "SELECT id FROM tags WHERE name_key = ?1",
                        params![key],
                        |row| row.get(0),
                    )?;
                    let linked = self.conn.execute(
                        "INSERT OR IGNORE INTO bookmark_tags (bookmark_id, tag_id) VALUES (?1, ?2)",
                        params![item.bookmark_id, tag_id],
                    )?;
                    if linked > 0 {
                        report.links_added += 1;
                    }
                }
            }
            self.conn.execute(
                r#"UPDATE bookmarks_search_docs
                   SET tags_text = COALESCE((
                       SELECT group_concat(name, ' ')
                       FROM (
                           SELECT t.name FROM bookmark_tags bt
                           JOIN tags t ON t.id = bt.tag_id
                           WHERE bt.bookmark_id = bookmarks_search_docs.bookmark_id
                           ORDER BY t.name
                       )
                   ), '')
                   WHERE bookmark_id IN (SELECT id FROM _eterea_tag_bridge)"#,
                [],
            )?;
            let affected_ids: Vec<String> =
                plan.iter().map(|item| item.bookmark_id.clone()).collect();
            self.queue_embeddings(&affected_ids)?;
            self.refresh_stats_snapshot()?;
            report.posts = plan.len();
            Ok(report)
        })();
        match result {
            Ok(report) => {
                self.conn.execute("COMMIT", [])?;
                Ok(report)
            }
            Err(error) => {
                let _ = self.conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    /// Body text and current tag names of one post, for rule suggestions.
    pub fn bookmark_tag_context(&self, bookmark_id: &str) -> Result<Option<(String, Vec<String>)>> {
        let content: Option<String> = self
            .conn
            .query_row(
                "SELECT content FROM bookmarks WHERE id = ?1",
                params![bookmark_id],
                |row| row.get(0),
            )
            .ok();
        let Some(content) = content else {
            return Ok(None);
        };
        let mut tags =
            self.tags_for_bookmark_ids(std::slice::from_ref(&bookmark_id.to_string()))?;
        let names = tags.remove(bookmark_id).unwrap_or_default();
        Ok(Some((content, names)))
    }

    /// Remove a persisted colour override so the tag returns to its seeded colour.
    pub fn reset_tag_color(&self, tag: &str) -> Result<bool> {
        self.clear_tag_color(tag)
    }

    /// Tags whose name starts with `prefix`, most-used first, for autocomplete.
    pub fn tag_suggestions(&self, prefix: &str, limit: usize) -> Result<Vec<TagSuggestion>> {
        let prefix = prefix.trim().trim_start_matches('#').trim();
        let like = prefix_like(&tag_key(prefix));
        let mut stmt = self.conn.prepare(
            r#"SELECT t.name, COUNT(bt.bookmark_id) AS usage
               FROM tags t
               LEFT JOIN bookmark_tags bt ON bt.tag_id = t.id
               WHERE t.name_key LIKE ?1 ESCAPE '\'
               GROUP BY t.id
               ORDER BY usage DESC, t.name ASC
               LIMIT ?2"#,
        )?;
        let rows = stmt.query_map(params![like, limit as i64], |row| {
            Ok(TagSuggestion {
                tag: row.get(0)?,
                count: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BookmarkBuilder, TagMutation};
    use crate::storage::BookmarkSelection;
    use chrono::{TimeZone, Utc};

    fn bookmark(id: &str, tags: &[&str]) -> crate::models::Bookmark {
        let mut builder = BookmarkBuilder::new()
            .tweet_url(format!("https://x.com/tags/status/{id}"))
            .content(format!("tag fixture {id}"))
            .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 12, 0, 0).unwrap())
            .author_handle("tags")
            .author_name("Tags");
        for tag in tags {
            builder = builder.add_tag(*tag);
        }
        builder.build().unwrap()
    }

    #[test]
    fn renaming_moves_associations_and_merges_into_an_existing_tag() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[
            bookmark("1", &["rustlang", "systems"]),
            bookmark("2", &["rustlang"]),
            bookmark("3", &["rust"]),
        ])
        .unwrap();

        let merged = db.rename_tag("rustlang", "rust").unwrap();
        assert!(merged.merged);
        assert_eq!(merged.affected, 2);
        assert!(db
            .get_top_tags(10)
            .unwrap()
            .iter()
            .all(|(tag, _)| tag != "rustlang"));
        let count = db
            .get_top_tags(10)
            .unwrap()
            .into_iter()
            .find(|(tag, _)| tag == "rust")
            .map(|(_, count)| count)
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(db.search("rustlang", 10).unwrap().len(), 0);
        assert_eq!(db.search("rust", 10).unwrap().len(), 3);
    }

    #[test]
    fn pruning_removes_unused_tags_and_their_colours() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[bookmark("1", &["kept", "orphan"])])
            .unwrap();
        db.set_tag_color("orphan", "#123456").unwrap();
        db.conn
            .execute("DELETE FROM bookmark_tags WHERE tag_id = (SELECT id FROM tags WHERE name = 'orphan')", [])
            .unwrap();
        assert_eq!(db.unused_tag_count().unwrap(), 1);
        let pruned = db.prune_unused_tags().unwrap();
        assert_eq!(pruned, 1);
        assert_eq!(db.unused_tag_count().unwrap(), 0);
        assert!(db.tag_suggestions("orphan", 5).unwrap().is_empty());
    }

    #[test]
    fn unused_tag_count_tracks_tags_losing_their_last_post() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[bookmark("1", &["kept"]), bookmark("2", &["lonely"])])
            .unwrap();
        assert_eq!(db.unused_tag_count().unwrap(), 0);
        // Deleting the only post that carried a tag leaves the tag row behind;
        // the count is what the sheet reports before pruning.
        let doomed = db
            .get_bookmarks(0, 10)
            .unwrap()
            .into_iter()
            .find(|bookmark| bookmark.content.ends_with('2'))
            .expect("the second fixture post")
            .id;
        db.delete_bookmark(&doomed).unwrap();
        assert_eq!(db.unused_tag_count().unwrap(), 1);
        assert_eq!(db.prune_unused_tags().unwrap(), 1);
        assert_eq!(db.unused_tag_count().unwrap(), 0);
        assert!(!db
            .get_top_tags(10)
            .unwrap()
            .iter()
            .any(|(tag, _)| tag == "lonely"));
    }

    #[test]
    fn suggestions_filter_by_prefix_and_rank_by_usage() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[
            bookmark("1", &["design", "design-system"]),
            bookmark("2", &["design"]),
            bookmark("3", &["systems"]),
        ])
        .unwrap();
        let suggestions = db.tag_suggestions("des", 10).unwrap();
        assert_eq!(suggestions[0].tag, "design");
        assert_eq!(suggestions[0].count, 2);
        assert!(suggestions.iter().any(|item| item.tag == "design-system"));
    }

    #[test]
    fn bridge_adds_only_missing_hashtags_case_insensitively() {
        let db = Database::open_memory().unwrap();
        let tagged = {
            let mut builder = BookmarkBuilder::new()
                .tweet_url("https://x.com/bridge/status/tagged".to_string())
                .content("#rustlang".to_string())
                .tweeted_at(Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap())
                .author_handle("bridge")
                .author_name("Bridge");
            builder = builder.add_tag("RustLang");
            builder.build().unwrap()
        };
        let untagged = BookmarkBuilder::new()
            .tweet_url("https://x.com/bridge/status/plain".to_string())
            .content("Notes on #RustLang and a fresh #newtag".to_string())
            .tweeted_at(Utc.with_ymd_and_hms(2024, 6, 2, 12, 0, 0).unwrap())
            .author_handle("bridge")
            .author_name("Bridge")
            .build()
            .unwrap();
        db.insert_bookmarks(&[tagged, untagged.clone()]).unwrap();

        // Only the post whose tags lack the mentions is planned. The archive
        // already has `RustLang`, so the bridge must link that tag rather than
        // create a second spelling of it.
        let plan = db.hashtag_bridge_plan().unwrap();
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert_eq!(
            plan[0].missing,
            vec!["rustlang".to_string(), "newtag".to_string()]
        );

        let report = db.apply_hashtag_bridge().unwrap();
        assert_eq!(report.posts, 1);
        assert_eq!(report.tags_added, 1, "only `newtag` is a new tag name");
        assert_eq!(report.links_added, 2);
        // The new tag is searchable at once: the search document was rebuilt.
        assert_eq!(db.search("newtag", 10).unwrap().len(), 1);
        // The associated tag is the pre-existing one, not a second `rustlang`.
        let (_, tags) = db
            .bookmark_tag_context(&untagged.id)
            .unwrap()
            .expect("context");
        assert!(tags.contains(&"RustLang".to_string()), "{tags:?}");

        // A second pass has nothing left to do.
        assert!(db.hashtag_bridge_plan().unwrap().is_empty());
        let again = db.apply_hashtag_bridge().unwrap();
        assert_eq!(again, HashtagBridgeReport::default());
    }

    #[test]
    fn colour_reset_removes_only_the_override() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[bookmark("1", &["colourful"])])
            .unwrap();
        db.set_tag_color("colourful", "#123456").unwrap();
        assert!(db.reset_tag_color("colourful").unwrap());
        assert!(db.tag_colors().unwrap().is_empty());
        assert!(!db.reset_tag_color("colourful").unwrap());
    }

    #[test]
    fn rename_and_prune_refresh_the_cached_stats_snapshot() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[
            bookmark("1", &["rustlang"]),
            bookmark("2", &["rust"]),
            bookmark("3", &["orphan"]),
        ])
        .unwrap();
        let initial = db.get_stats().unwrap();
        assert_eq!(initial.unique_tags, 3);

        db.rename_tag("rustlang", "rust").unwrap();
        let after_rename = db.get_stats().unwrap();
        assert_eq!(after_rename.unique_tags, 2);
        let rust_count = after_rename
            .top_tags
            .iter()
            .find(|(tag, _)| tag == "rust")
            .map(|(_, count)| *count);
        assert_eq!(rust_count, Some(2));
        assert!(after_rename
            .top_tags
            .iter()
            .all(|(tag, _)| tag != "rustlang"));

        // Deleting the only post that carried `orphan` leaves its tag row
        // behind until the pruning action runs.
        let orphan = db
            .get_bookmarks(0, 10)
            .unwrap()
            .into_iter()
            .find(|stored| stored.content.ends_with('3'))
            .expect("orphan fixture post");
        db.delete_bookmark(&orphan.id).unwrap();
        assert_eq!(db.get_stats().unwrap().unique_tags, 2);

        assert_eq!(db.prune_unused_tags().unwrap(), 1);
        let after_prune = db.get_stats().unwrap();
        assert_eq!(after_prune.unique_tags, 1);
        assert!(after_prune.top_tags.iter().all(|(tag, _)| tag != "orphan"));
    }

    #[test]
    fn rename_queues_only_the_affected_posts_for_embedding() {
        let db = Database::open_memory().unwrap();
        let first = bookmark("1", &["rustlang"]);
        let second = bookmark("2", &["rustlang"]);
        let untouched = bookmark("3", &["design"]);
        db.insert_bookmarks(&[first.clone(), second.clone(), untouched.clone()])
            .unwrap();
        for queued in db.pending_embeddings(10).unwrap() {
            db.store_embedding(&queued, "m1", &[1.0, 0.0]).unwrap();
        }
        assert_eq!(db.pending_embedding_count().unwrap(), 0);

        db.rename_tag("rustlang", "rust").unwrap();
        let mut pending = db.pending_embeddings(10).unwrap();
        pending.sort();
        let mut expected = vec![first.id.clone(), second.id.clone()];
        expected.sort();
        assert_eq!(pending, expected);
        assert!(!pending.contains(&untouched.id));
    }

    #[test]
    fn bridge_refreshes_stats_and_queues_changed_posts_for_embedding() {
        let db = Database::open_memory().unwrap();
        let post = {
            let mut builder = BookmarkBuilder::new()
                .tweet_url("https://x.com/tags/status/bridge".to_string())
                .content("Notes on #rust".to_string())
                .tweeted_at(Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap())
                .author_handle("tags")
                .author_name("Tags");
            builder = builder.add_tag("design");
            builder.build().unwrap()
        };
        db.insert_bookmarks(&[post.clone(), bookmark("2", &["kept"])])
            .unwrap();
        for queued in db.pending_embeddings(10).unwrap() {
            db.store_embedding(&queued, "m1", &[1.0, 0.0]).unwrap();
        }
        assert_eq!(db.pending_embedding_count().unwrap(), 0);
        assert_eq!(db.get_stats().unwrap().unique_tags, 2);

        let report = db.apply_hashtag_bridge().unwrap();
        assert_eq!(report.posts, 1);
        let stats = db.get_stats().unwrap();
        assert_eq!(stats.unique_tags, 3);
        assert!(stats
            .top_tags
            .iter()
            .any(|(tag, count)| tag == "rust" && *count == 1));
        assert_eq!(db.pending_embeddings(10).unwrap(), vec![post.id.clone()]);
        assert_eq!(db.pending_embedding_count().unwrap(), 1);
    }

    #[test]
    fn unicode_tags_merge_and_rename_without_duplicates() {
        let db = Database::open_memory().unwrap();
        let first = bookmark("1", &["Übung"]);
        let second = bookmark("2", &["übung"]);
        let first_id = first.id.clone();
        let second_id = second.id.clone();
        db.insert_bookmarks(&[first, second]).unwrap();
        let names: Vec<String> = {
            let mut statement = db
                .conn
                .prepare("SELECT name FROM tags WHERE name_key = 'übung'")
                .unwrap();
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap();
            rows.collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        assert_eq!(
            names,
            vec!["Übung".to_string()],
            "case variants share one tag row"
        );
        assert_eq!(db.get_top_tags(10).unwrap(), vec![("Übung".to_string(), 2)]);

        db.set_tag_color("Übung", "#123456").unwrap();
        let report = db.rename_tag("übung", "ruhe").unwrap();
        assert_eq!(report.affected, 2);
        assert_eq!(
            db.load_bookmark_tags(&first_id).unwrap(),
            vec!["ruhe".to_string()]
        );
        assert_eq!(
            db.load_bookmark_tags(&second_id).unwrap(),
            vec!["ruhe".to_string()]
        );
        assert!(db
            .get_top_tags(10)
            .unwrap()
            .iter()
            .all(|(tag, _)| tag != "Übung"));
        assert_eq!(db.get_tag_color("ruhe").unwrap().unwrap().color, "#123456");
        assert!(db.get_tag_color("Übung").unwrap().is_none());

        let noop = db.rename_tag("RÜHE", "ruhe").unwrap();
        assert_eq!(noop.affected, 0);
        assert_eq!(noop.tag, "ruhe");
    }

    #[test]
    fn directories_ignore_zero_use_tags_until_the_explicit_prune() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[bookmark("1", &["kept"]), bookmark("2", &["orphan"])])
            .unwrap();
        db.set_tag_color("orphan", "#123456").unwrap();
        let doomed = db
            .get_bookmarks(0, 10)
            .unwrap()
            .into_iter()
            .find(|stored| stored.content.ends_with('2'))
            .expect("the second fixture post")
            .id;
        db.delete_bookmark(&doomed).unwrap();

        // The tag row stays for the explicit prune action.
        assert_eq!(db.unused_tag_count().unwrap(), 1);
        let (topics, total) = db.topic_page(0, 10, None).unwrap();
        assert_eq!(total, 1, "zero-use tags are not a topic directory entry");
        assert_eq!(topics, vec![("kept".to_string(), 1)]);
        assert!(db
            .get_all_tags()
            .unwrap()
            .iter()
            .all(|(tag, _)| tag != "orphan"));
        assert!(db
            .get_stats()
            .unwrap()
            .top_tags
            .iter()
            .all(|(tag, _)| tag != "orphan"));

        assert_eq!(db.prune_unused_tags().unwrap(), 1);
        assert_eq!(db.unused_tag_count().unwrap(), 0);
        assert!(db.get_tag_color("orphan").unwrap().is_none());
    }

    #[test]
    fn tag_mutations_clear_colors_of_tags_they_orphan() {
        let db = Database::open_memory().unwrap();
        let post = bookmark("1", &["kept", "doomed"]);
        db.insert_bookmarks(std::slice::from_ref(&post)).unwrap();
        db.set_tag_color("doomed", "#123456").unwrap();

        let result = db
            .apply_tag_mutation(
                &BookmarkSelection::single(&post.id),
                &TagMutation::Set(vec!["kept".to_string()]),
            )
            .unwrap();
        assert_eq!(result.affected, 1);
        assert_eq!(db.unused_tag_count().unwrap(), 0);
        assert!(
            db.get_tag_color("doomed").unwrap().is_none(),
            "delete_orphan_tags must also remove the orphan colour row"
        );
        assert!(db.tag_colors().unwrap().is_empty());
    }

    #[test]
    fn suggestions_treat_wildcards_as_literal_prefix_characters() {
        let db = Database::open_memory().unwrap();
        db.insert_bookmarks(&[
            bookmark("1", &["a%b"]),
            bookmark("2", &["a_b"]),
            bookmark("3", &["a\\b"]),
            bookmark("4", &["axb"]),
        ])
        .unwrap();
        let tags = |prefix: &str| -> Vec<String> {
            db.tag_suggestions(prefix, 10)
                .unwrap()
                .into_iter()
                .map(|suggestion| suggestion.tag)
                .collect()
        };
        assert_eq!(tags("a%"), vec!["a%b"]);
        assert_eq!(tags("a_"), vec!["a_b"]);
        assert_eq!(tags("a\\"), vec!["a\\b"]);
        assert_eq!(tags("ax"), vec!["axb"]);
    }
}
