//! Ingestion module for importing bookmarks from various formats
//!
//! Supports:
//! - Legacy CSV format (Dewey export)
//! - New CSV format (Twitter/X export)
//! - JSON format
//! - Archive JS format (`window.YTD... = [...]`)
//! - X API v2 JSON (`data` + `includes.tweets/users/media`)

mod csv_parser;
mod date_parse;
mod export_parser;
mod json_parser;
mod media_metadata;
mod quote_metadata;
mod url_entities;

pub use csv_parser::{CsvFormat, LegacyCsvParser, NewCsvParser};
pub use export_parser::ExportCsvParser;
pub use json_parser::JsonParser;

use crate::models::Bookmark;
use crate::storage::Database;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tracing::info;

/// Maximum number of rejected-row samples retained in a [`ParseReport`].
pub const MAX_SKIPPED_SAMPLES: usize = 20;
const MAX_SKIPPED_REASON_CHARS: usize = 240;

/// One rejected import row or archive entry, kept as a bounded sample.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkippedRow {
    /// Where the row came from: a row/entry label or a zip entry name.
    pub location: String,
    /// Why the row could not be imported.
    pub reason: String,
}

/// Outcome of parsing an import source with rejected rows reported explicitly
/// instead of being silently dropped.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ParseReport {
    /// Rows that parsed successfully.
    pub bookmarks: Vec<Bookmark>,
    /// Total rejected rows/entries, including those past the sample bound.
    pub rejected: usize,
    /// Up to [`MAX_SKIPPED_SAMPLES`] rejected rows with their reasons.
    pub skipped: Vec<SkippedRow>,
}

impl ParseReport {
    /// True when the source contained no rejected rows.
    pub fn is_clean(&self) -> bool {
        self.rejected == 0
    }

    /// Consume the report and return only the accepted bookmarks.
    pub fn into_bookmarks(self) -> Vec<Bookmark> {
        self.bookmarks
    }

    pub(crate) fn reject(&mut self, location: impl Into<String>, reason: impl Into<String>) {
        self.rejected += 1;
        self.record_sample(location, reason);
    }

    pub(crate) fn record_sample(&mut self, location: impl Into<String>, reason: impl Into<String>) {
        if self.skipped.len() >= MAX_SKIPPED_SAMPLES {
            return;
        }
        self.skipped.push(SkippedRow {
            location: location.into(),
            reason: bounded_reason(reason.into()),
        });
    }
}

/// Result of parsing one file and inserting its accepted bookmarks.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct IngestReport {
    pub parsed: ParseReport,
    pub inserted: usize,
}

fn bounded_reason(reason: String) -> String {
    if reason.chars().count() <= MAX_SKIPPED_REASON_CHARS {
        return reason;
    }
    let mut out: String = reason.chars().take(MAX_SKIPPED_REASON_CHARS).collect();
    out.push('…');
    out
}

/// Main ingestion engine that auto-detects format and imports bookmarks
#[derive(Default)]
pub struct Ingester;

impl Ingester {
    pub fn new() -> Self {
        Self
    }

    /// Ingest bookmarks from a file, auto-detecting the format
    pub fn ingest_file(&self, path: &Path, db: &Database) -> Result<usize> {
        Ok(self.ingest_file_report(path, db)?.inserted)
    }

    /// Ingest a file and return the structured parse report alongside the
    /// inserted count, so callers can surface malformed rows.
    pub fn ingest_file_report(&self, path: &Path, db: &Database) -> Result<IngestReport> {
        let parsed = self.parse_file_report(path)?;
        let inserted = self.insert_bookmarks(&parsed.bookmarks, db)?;
        Ok(IngestReport { parsed, inserted })
    }

    /// Parse bookmarks from a file without inserting them.
    pub fn parse_file(&self, path: &Path) -> Result<Vec<Bookmark>> {
        Ok(self.parse_file_report(path)?.bookmarks)
    }

    /// Parse a file and report rejected rows instead of dropping them silently.
    pub fn parse_file_report(&self, path: &Path) -> Result<ParseReport> {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();

        match extension.as_str() {
            "zip" => self.parse_zip_report(path),
            "csv" => self.parse_csv_report(path),
            "json" | "js" => self.parse_json_report(path),
            _ => Err(Error::UnsupportedFileType(extension)),
        }
    }

    /// Walk an X archive `.zip` and parse every supported entry.
    ///
    /// The downloaded X archive can be imported directly: bookmark entries
    /// (`.js`, `.json`, `.csv`) are parsed and concatenated; other archive
    /// entries are ignored, and malformed entries are skipped as long as at
    /// least one entry parses.
    fn parse_zip_report(&self, path: &Path) -> Result<ParseReport> {
        let file = std::fs::File::open(path)?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|error| Error::InvalidFormat(format!("not a zip archive: {error}")))?;
        let mut report = ParseReport::default();
        let mut parsed_entries = 0usize;
        let mut skipped_entries = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|error| Error::Other(format!("cannot read zip entry: {error}")))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_string();
            let extension = std::path::Path::new(&name)
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.to_lowercase())
                .unwrap_or_default();
            if !matches!(extension.as_str(), "js" | "json" | "csv") {
                continue;
            }
            let mut content = String::new();
            if let Err(error) = std::io::Read::read_to_string(&mut entry, &mut content) {
                skipped_entries.push(format!("{name}: {error}"));
                report.reject(name, error.to_string());
                continue;
            }
            match self.parse_content_report(&extension, &content) {
                Ok(mut entry_report) => {
                    parsed_entries += 1;
                    report.bookmarks.append(&mut entry_report.bookmarks);
                    report.rejected += entry_report.rejected;
                    for sample in entry_report.skipped {
                        report.record_sample(format!("{name}: {}", sample.location), sample.reason);
                    }
                }
                Err(error) => {
                    skipped_entries.push(format!("{name}: {error}"));
                    report.reject(name, error.to_string());
                }
            }
        }
        if parsed_entries == 0 {
            return Err(Error::InvalidFormat(
                "zip has no .js, .json or .csv entries".to_string(),
            ));
        }
        if report.bookmarks.is_empty() {
            return Err(Error::InvalidFormat(format!(
                "zip contains no bookmarks ({parsed_entries} entry(s) parsed)"
            )));
        }
        if !skipped_entries.is_empty() {
            info!(
                "Skipped {} zip entries: {}",
                skipped_entries.len(),
                skipped_entries.join("; ")
            );
        }
        info!(
            "Parsed {} bookmarks from {} zip entries ({} rows rejected)",
            report.bookmarks.len(),
            parsed_entries,
            report.rejected
        );
        Ok(report)
    }

    /// Parse bookmarks from raw content using the file extension.
    pub fn parse_content(&self, extension: &str, content: &str) -> Result<Vec<Bookmark>> {
        Ok(self.parse_content_report(extension, content)?.bookmarks)
    }

    /// Parse raw content and report rejected rows instead of dropping them.
    pub fn parse_content_report(&self, extension: &str, content: &str) -> Result<ParseReport> {
        match extension.to_lowercase().as_str() {
            "csv" => self.parse_csv_content_report(content),
            "json" | "js" => self.parse_json_content_report(content),
            other => Err(Error::UnsupportedFileType(other.to_string())),
        }
    }

    /// Parse from CSV, auto-detecting the format variant
    fn parse_csv_report(&self, path: &Path) -> Result<ParseReport> {
        let format = CsvFormat::detect(path)?;
        info!("Detected CSV format: {:?}", format);

        match format {
            CsvFormat::Legacy => LegacyCsvParser::new().parse_report(path),
            CsvFormat::New => NewCsvParser::new().parse_report(path),
            CsvFormat::EtereaExport => {
                let parser = ExportCsvParser::new();
                let file = std::fs::File::open(path)?;
                parser.parse_report(std::io::BufReader::new(file))
            }
        }
    }

    /// Parse from JSON / archive-JS
    fn parse_json_report(&self, path: &Path) -> Result<ParseReport> {
        JsonParser::new().parse_report(path)
    }

    fn parse_csv_content_report(&self, content: &str) -> Result<ParseReport> {
        match CsvFormat::detect_from_content(content)? {
            CsvFormat::Legacy => LegacyCsvParser::new().parse_str_report(content),
            CsvFormat::New => NewCsvParser::new().parse_str_report(content),
            CsvFormat::EtereaExport => ExportCsvParser::new().parse_str_report(content),
        }
    }

    fn parse_json_content_report(&self, content: &str) -> Result<ParseReport> {
        JsonParser::new().parse_str_report(content)
    }

    /// Insert every parsed bookmark in one transaction.
    fn insert_bookmarks(&self, bookmarks: &[Bookmark], db: &Database) -> Result<usize> {
        let total = bookmarks.len();
        info!("Inserting {} bookmarks", total);

        let inserted = db.insert_bookmarks(bookmarks)?;
        info!("Successfully inserted {} bookmarks", inserted);
        Ok(inserted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const BOOKMARKS_JS: &str = r#"window.YTD.bookmark.part0 = [{"bookmark": {"tweetId":"999","createdAt":"2024-08-25T10:52:35.000Z","screen_name":"sveltejs","name":"Svelte","full_text":"Runes are here","expandedUrl":"https://x.com/sveltejs/status/999"}}];"#;

    fn archive_zip(entries: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("twitter-archive.zip");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        for (name, content) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        (dir, path)
    }

    #[test]
    fn zip_archives_are_parsed_entry_by_entry() {
        let (_dir, path) = archive_zip(&[
            ("data/bookmark.js", BOOKMARKS_JS),
            ("data/like.js", "window.YTD.like.part0 = [];"),
            ("README.txt", "not bookmarks"),
        ]);

        let bookmarks = Ingester::new().parse_file(&path).unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].author_handle, "sveltejs");
        assert_eq!(bookmarks[0].tweet_url, "https://x.com/sveltejs/status/999");
    }

    #[test]
    fn zip_without_bookmark_entries_is_an_error() {
        let (_dir, path) = archive_zip(&[("data/like.js", "window.YTD.like.part0 = [];")]);
        let error = Ingester::new().parse_file(&path).unwrap_err();
        assert!(matches!(error, Error::InvalidFormat(_)), "{error:?}");
    }

    #[test]
    fn zip_with_malformed_entries_skips_them_and_keeps_the_good_ones() {
        let (_dir, path) = archive_zip(&[
            ("data/broken.js", "window.YTD.tweets.part0 = K];[\n"),
            ("data/bookmark.js", BOOKMARKS_JS),
        ]);
        let bookmarks = Ingester::new().parse_file(&path).unwrap();
        assert_eq!(bookmarks.len(), 1);
    }

    #[test]
    fn malformed_json_rows_are_counted_and_sampled() {
        let content = r#"[
            {"tweet_url":"https://x.com/a/status/1","tweeted_at":"2024-05-01T00:00:00Z","content":"ok","screen_name":"a","name":"A"},
            {"tweet_url":"https://x.com/a/status/2","screen_name":"a","name":"A"}
        ]"#;
        let report = Ingester::new()
            .parse_content_report("json", content)
            .unwrap();
        assert_eq!(report.bookmarks.len(), 1);
        assert_eq!(report.rejected, 1);
        assert!(!report.is_clean());
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].location, "entry 1");
        assert!(
            report.skipped[0].reason.contains("Missing date"),
            "reason should explain the skip: {}",
            report.skipped[0].reason
        );
        // Existing source-compatible wrapper still returns only bookmarks.
        let legacy = Ingester::new().parse_content("json", content).unwrap();
        assert_eq!(legacy.len(), 1);
    }

    #[test]
    fn malformed_csv_rows_are_counted_and_sampled() {
        let csv = "Tweet Date,Posted By,Profile Pic,Profile URL,Handle,Tweet URL,Content,Tags,Comments,Media\n\
                   \"02:51 PM, May 01, 2024\",Ada,,,ada,https://x.com/ada/status/1,hello,rust,,\n\
                   not-a-date,Bea,,,bea,https://x.com/bea/status/2,bad,,\n";
        let report = Ingester::new().parse_content_report("csv", csv).unwrap();
        assert_eq!(report.bookmarks.len(), 1);
        assert_eq!(report.rejected, 1);
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].location, "row 3");
        assert!(
            report.skipped[0].reason.contains("Could not parse date"),
            "{}",
            report.skipped[0].reason
        );
    }

    #[test]
    fn skipped_samples_are_bounded_but_the_count_is_exact() {
        let rows: Vec<String> = (0..(MAX_SKIPPED_SAMPLES + 5))
            .map(|index| {
                format!(
                    r#"{{"tweet_url":"https://x.com/a/status/{index}","screen_name":"a","name":"A"}}"#
                )
            })
            .collect();
        let content = format!("[{}]", rows.join(","));
        let report = Ingester::new()
            .parse_content_report("json", &content)
            .unwrap();
        assert!(report.bookmarks.is_empty());
        assert_eq!(report.rejected, MAX_SKIPPED_SAMPLES + 5);
        assert_eq!(report.skipped.len(), MAX_SKIPPED_SAMPLES);
    }

    #[test]
    fn zip_report_counts_skipped_entries() {
        let (_dir, path) = archive_zip(&[
            ("data/broken.js", "window.YTD.tweets.part0 = K];[\n"),
            ("data/bookmark.js", BOOKMARKS_JS),
        ]);
        let report = Ingester::new().parse_file_report(&path).unwrap();
        assert_eq!(report.bookmarks.len(), 1);
        assert_eq!(report.rejected, 1);
        assert_eq!(report.skipped.len(), 1);
        assert!(
            report.skipped[0].location.contains("data/broken.js"),
            "{}",
            report.skipped[0].location
        );
    }

    #[test]
    fn ingest_file_report_returns_inserted_count_and_rejections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rows.json");
        std::fs::write(
            &path,
            r#"[
                {"tweet_url":"https://x.com/a/status/1","tweeted_at":"2024-05-01T00:00:00Z","content":"ok","screen_name":"a","name":"A"},
                {"tweet_url":"https://x.com/a/status/2","screen_name":"a","name":"A"}
            ]"#,
        )
        .unwrap();
        let db = Database::open_memory().unwrap();

        let report = Ingester::new().ingest_file_report(&path, &db).unwrap();

        assert_eq!(report.inserted, 1);
        assert_eq!(report.parsed.bookmarks.len(), 1);
        assert_eq!(report.parsed.rejected, 1);
        assert_eq!(db.count_bookmarks().unwrap(), 1);
    }
}
