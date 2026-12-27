//! Directory-style aggregate read queries.

use super::database::Database;
use super::like_pattern::contains_like;
use super::queries::AuthorStats;
use crate::models::tag_key;
use crate::Result;

impl Database {
    pub fn get_all_authors(&self) -> Result<Vec<AuthorStats>> {
        let mut stmt = self.conn.prepare_cached(
            r#"SELECT author_handle,
                      author_name,
                      author_profile_image,
                      bookmark_count,
                      favorite_count
               FROM author_stats
               ORDER BY bookmark_count DESC, author_handle ASC"#,
        )?;

        let authors = stmt
            .query_map([], |row| {
                Ok(AuthorStats {
                    handle: row.get(0)?,
                    name: row.get(1)?,
                    profile_image: row.get(2)?,
                    bookmark_count: row.get(3)?,
                    favorite_count: row.get(4)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(authors)
    }

    /// Paged author directory with an optional case-insensitive name/handle
    /// filter. Returns `(authors, total)` where total ignores pagination.
    pub fn author_page(
        &self,
        offset: usize,
        limit: usize,
        filter: Option<&str>,
    ) -> Result<(Vec<AuthorStats>, i64)> {
        let pattern = filter
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(contains_like);

        let total: i64 = match &pattern {
            Some(pattern) => self.conn.query_row(
                "SELECT COUNT(*) FROM author_stats WHERE author_handle LIKE ?1 ESCAPE '\\' OR author_name LIKE ?1 ESCAPE '\\'",
                rusqlite::params![pattern],
                |row| row.get(0),
            )?,
            None => self
                .conn
                .query_row("SELECT COUNT(*) FROM author_stats", [], |row| row.get(0))?,
        };

        let sql = match &pattern {
            Some(_) => {
                r#"SELECT author_handle, author_name, author_profile_image,
                          bookmark_count, favorite_count
                   FROM author_stats
                   WHERE author_handle LIKE ?1 ESCAPE '\' OR author_name LIKE ?1 ESCAPE '\'
                   ORDER BY bookmark_count DESC, author_handle ASC
                   LIMIT ?2 OFFSET ?3"#
            }
            None => {
                r#"SELECT author_handle, author_name, author_profile_image,
                          bookmark_count, favorite_count
                   FROM author_stats
                   ORDER BY bookmark_count DESC, author_handle ASC
                   LIMIT ?1 OFFSET ?2"#
            }
        };
        let mut stmt = self.conn.prepare(sql)?;
        let authors = match &pattern {
            Some(pattern) => stmt
                .query_map(
                    rusqlite::params![pattern, limit as i64, offset as i64],
                    author_stats_from_row,
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?,
            None => stmt
                .query_map(
                    rusqlite::params![limit as i64, offset as i64],
                    author_stats_from_row,
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?,
        };
        Ok((authors, total))
    }

    /// Paged topic directory with an optional case-insensitive tag filter.
    pub fn topic_page(
        &self,
        offset: usize,
        limit: usize,
        filter: Option<&str>,
    ) -> Result<(Vec<(String, i64)>, i64)> {
        let pattern = filter
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(|value| contains_like(&tag_key(value)));

        let total: i64 = match &pattern {
            Some(pattern) => self.conn.query_row(
                "SELECT COUNT(*) FROM tags t WHERE t.name_key LIKE ?1 ESCAPE '\\' \
                 AND EXISTS (SELECT 1 FROM bookmark_tags bt WHERE bt.tag_id = t.id)",
                rusqlite::params![pattern],
                |row| row.get(0),
            )?,
            None => self.conn.query_row(
                "SELECT COUNT(*) FROM tags t \
                 WHERE EXISTS (SELECT 1 FROM bookmark_tags bt WHERE bt.tag_id = t.id)",
                [],
                |row| row.get(0),
            )?,
        };

        let sql = match &pattern {
            Some(_) => {
                r#"SELECT t.name, COUNT(bt.bookmark_id) AS bookmark_count
                   FROM tags t
                   INNER JOIN bookmark_tags bt ON bt.tag_id = t.id
                   WHERE t.name_key LIKE ?1 ESCAPE '\'
                   GROUP BY t.id
                   ORDER BY bookmark_count DESC, t.name ASC
                   LIMIT ?2 OFFSET ?3"#
            }
            None => {
                r#"SELECT t.name, COUNT(bt.bookmark_id) AS bookmark_count
                   FROM tags t
                   INNER JOIN bookmark_tags bt ON bt.tag_id = t.id
                   GROUP BY t.id
                   ORDER BY bookmark_count DESC, t.name ASC
                   LIMIT ?1 OFFSET ?2"#
            }
        };
        let mut stmt = self.conn.prepare(sql)?;
        let topics = match &pattern {
            Some(pattern) => stmt
                .query_map(
                    rusqlite::params![pattern, limit as i64, offset as i64],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?,
            None => stmt
                .query_map(rusqlite::params![limit as i64, offset as i64], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?,
        };
        Ok((topics, total))
    }

    /// Get all unique tags with counts
    pub fn get_all_tags(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            r#"SELECT t.name, COUNT(bt.bookmark_id) as count
               FROM tags t
               INNER JOIN bookmark_tags bt ON bt.tag_id = t.id
               GROUP BY t.id
               ORDER BY count DESC"#,
        )?;

        let tags = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(tags)
    }
}

fn author_stats_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthorStats> {
    Ok(AuthorStats {
        handle: row.get(0)?,
        name: row.get(1)?,
        profile_image: row.get(2)?,
        bookmark_count: row.get(3)?,
        favorite_count: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BookmarkBuilder;
    use chrono::{TimeZone, Utc};

    #[test]
    fn author_and_topic_pages_filter_and_paginate() {
        let db = Database::open_memory().unwrap();
        let mut bookmarks = Vec::new();
        for (index, handle) in ["ada", "bea", "cy"].into_iter().enumerate() {
            bookmarks.push(
                BookmarkBuilder::new()
                    .tweet_url(format!("https://x.com/{handle}/status/{index}"))
                    .content(format!("directory {handle}"))
                    .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 12, 0, 0).unwrap())
                    .author_handle(handle)
                    .author_name(handle)
                    .add_tag(if index == 0 { "rust" } else { "design" })
                    .build()
                    .unwrap(),
            );
        }
        db.insert_bookmarks(&bookmarks).unwrap();

        let (authors, total) = db.author_page(0, 2, None).unwrap();
        assert_eq!(total, 3);
        assert_eq!(authors.len(), 2);

        let (filtered, total) = db.author_page(0, 10, Some("be")).unwrap();
        assert_eq!(total, 1);
        assert_eq!(filtered[0].handle, "bea");

        let (topics, total) = db.topic_page(0, 10, None).unwrap();
        assert_eq!(total, 2);
        assert!(topics
            .iter()
            .any(|(tag, count)| tag == "rust" && *count == 1));

        let (filtered_topics, total) = db.topic_page(0, 10, Some("DES")).unwrap();
        assert_eq!(total, 1);
        assert_eq!(filtered_topics[0].0, "design");
    }

    #[test]
    fn filters_escape_wildcards_and_fold_unicode_tag_case() {
        let db = Database::open_memory().unwrap();
        let mut bookmarks = Vec::new();
        for (index, (handle, tag)) in [
            ("a%b", "a%b"),
            ("a_b", "a_b"),
            ("a\\b", "a\\b"),
            ("axb", "Ärger"),
        ]
        .into_iter()
        .enumerate()
        {
            bookmarks.push(
                BookmarkBuilder::new()
                    .tweet_url(format!("https://x.com/filter/status/{index}"))
                    .content(format!("filter fixture {index}"))
                    .tweeted_at(Utc.with_ymd_and_hms(2024, 5, 1, 12, 0, 0).unwrap())
                    .author_handle(handle)
                    .author_name(handle)
                    .add_tag(tag)
                    .build()
                    .unwrap(),
            );
        }
        db.insert_bookmarks(&bookmarks).unwrap();

        for (filter, expected) in [("a%b", "a%b"), ("a_b", "a_b"), ("a\\b", "a\\b")] {
            let (authors, total) = db.author_page(0, 10, Some(filter)).unwrap();
            assert_eq!(total, 1, "author filter {filter:?}");
            assert_eq!(authors[0].handle, expected);

            let (topics, total) = db.topic_page(0, 10, Some(filter)).unwrap();
            assert_eq!(total, 1, "topic filter {filter:?}");
            assert_eq!(topics[0].0, expected);
        }

        // LIKE matching on the normalized tag key folds Unicode case, not just
        // ASCII.
        let (topics, total) = db.topic_page(0, 10, Some("ÄRGER")).unwrap();
        assert_eq!(total, 1);
        assert_eq!(topics[0].0, "Ärger");
    }
}
