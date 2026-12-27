//! Reader-chosen tag colors, validated as `#rrggbb`.

use super::database::Database;
use crate::models::{tag_key, TagColor};
use crate::{Error, Result};
use eterea_logic::is_valid_hex_color;
use rusqlite::params;

fn color_tag_key(tag: &str) -> String {
    tag_key(tag.trim().trim_start_matches('#').trim())
}

impl Database {
    /// Validate and store a tag color. Returns the stored row.
    pub fn set_tag_color(&self, tag: &str, color: &str) -> Result<TagColor> {
        let tag = tag.trim().trim_start_matches('#').trim();
        if tag.is_empty() {
            return Err(Error::Other("tag color needs a tag name".to_string()));
        }
        let color = color.trim();
        if !is_valid_hex_color(color) {
            return Err(Error::Other(format!(
                "invalid tag color '{color}': expected #rrggbb"
            )));
        }

        let key = color_tag_key(tag);
        // Remove any existing row for the same Unicode-folded tag name: the
        // table's primary key only folds ASCII, so `Ä` and `ä` would otherwise
        // both survive as separate colors.
        for existing in self.tag_colors()? {
            if color_tag_key(&existing.tag) == key {
                self.conn.execute(
                    "DELETE FROM tag_colors WHERE tag = ?1",
                    params![existing.tag],
                )?;
            }
        }
        // Store the canonical spelling from `tags` when the tag exists, so the
        // color row follows the tag row's display name.
        let stored_tag = self
            .conn
            .query_row(
                "SELECT name FROM tags WHERE name_key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_else(|_| tag.to_string());
        self.conn.execute(
            r#"INSERT INTO tag_colors (tag, color) VALUES (?1, ?2)
               ON CONFLICT(tag) DO UPDATE SET color = excluded.color"#,
            params![stored_tag, color],
        )?;
        Ok(TagColor {
            tag: stored_tag,
            color: color.to_string(),
        })
    }

    /// One tag's color, case-insensitively resolved.
    pub fn get_tag_color(&self, tag: &str) -> Result<Option<TagColor>> {
        let key = color_tag_key(tag);
        let trimmed = tag.trim().trim_start_matches('#').trim();
        let mut fallback = None;
        for color in self.tag_colors()? {
            if color_tag_key(&color.tag) != key {
                continue;
            }
            if color.tag == trimmed {
                return Ok(Some(color));
            }
            if fallback.is_none() {
                fallback = Some(color);
            }
        }
        Ok(fallback)
    }

    /// Every stored tag color, ordered by tag name for deterministic rendering.
    pub fn tag_colors(&self) -> Result<Vec<TagColor>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag, color FROM tag_colors ORDER BY tag COLLATE NOCASE")?;
        let colors = stmt
            .query_map([], |row| {
                Ok(TagColor {
                    tag: row.get(0)?,
                    color: row.get(1)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(colors)
    }

    /// Remove a tag color. Returns whether a row was removed.
    pub fn clear_tag_color(&self, tag: &str) -> Result<bool> {
        let key = color_tag_key(tag);
        let mut removed = 0usize;
        for color in self.tag_colors()? {
            if color_tag_key(&color.tag) == key {
                removed += self
                    .conn
                    .execute("DELETE FROM tag_colors WHERE tag = ?1", params![color.tag])?;
            }
        }
        Ok(removed > 0)
    }

    /// Delete color rows whose tag no longer exists in `tags`.
    pub(crate) fn delete_orphan_tag_colors(&self) -> Result<usize> {
        let mut statement = self.conn.prepare("SELECT name FROM tags")?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(statement);
        let keys: std::collections::HashSet<String> =
            names.iter().map(|name| tag_key(name)).collect();
        drop(names);
        let mut removed = 0usize;
        for color in self.tag_colors()? {
            if !keys.contains(&color_tag_key(&color.tag)) {
                removed += self
                    .conn
                    .execute("DELETE FROM tag_colors WHERE tag = ?1", params![color.tag])?;
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_colors_are_validated_and_case_insensitive() {
        let db = Database::open_memory().unwrap();

        let stored = db.set_tag_color("Rust", "#2447B8").unwrap();
        assert_eq!(stored.tag, "Rust");
        assert_eq!(db.get_tag_color("rust").unwrap().unwrap().color, "#2447B8");
        assert_eq!(db.tag_colors().unwrap().len(), 1);

        db.set_tag_color("rust", "#b4452f").unwrap();
        assert_eq!(db.tag_colors().unwrap().len(), 1);
        assert_eq!(db.get_tag_color("RUST").unwrap().unwrap().color, "#b4452f");

        assert!(db.set_tag_color("rust", "b4452f").is_err());
        assert!(db.set_tag_color("rust", "#fff").is_err());
        assert!(db.set_tag_color("", "#b4452f").is_err());

        assert!(db.clear_tag_color("rust").unwrap());
        assert!(!db.clear_tag_color("rust").unwrap());
    }
}
