use super::import_preview::{
    build_import_preview_with_duplicates, import_error_preview, skipped_samples,
};
use super::AppServices;
use crate::types::{
    ImportBatchPreview, ImportBatchSummary, ImportFileResult, ImportPhase, ImportPreview,
    ImportProgress, ImportSummary,
};
use anyhow::{bail, Context, Result};
use eterea_core::{Bookmark, Ingester, ParseReport};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

impl AppServices {
    pub fn import_file(&self, path: &Path) -> Result<usize> {
        let report = self.parse_import_file_report(path)?;
        self.db
            .insert_bookmarks(&report.bookmarks)
            .with_context(|| format!("failed to store imported bookmarks from {}", path.display()))
    }

    pub fn preview_import_file(&self, path: &Path) -> Result<ImportPreview> {
        let report = self.parse_import_file_report(path)?;
        let duplicates = self.duplicate_count(&report.bookmarks)?;
        Ok(build_import_preview_with_duplicates(
            path, &report, duplicates,
        ))
    }

    pub fn import_file_with_preview(&self, path: &Path) -> Result<ImportSummary> {
        let preview = self.preview_import_file(path)?;
        let imported_count = self.import_file(path)?;
        Ok(ImportSummary {
            preview,
            imported_count,
        })
    }

    pub fn import_content(&self, filename: &str, content: &str) -> Result<usize> {
        let extension = Path::new(filename)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let ingester = Ingester::new();
        let report = ingester
            .parse_content_report(extension, content)
            .with_context(|| format!("failed to parse imported content for {filename}"))?;
        self.db
            .insert_bookmarks(&report.bookmarks)
            .with_context(|| format!("failed to store imported bookmarks for {filename}"))
    }

    pub fn preview_import_content(&self, filename: &str, content: &str) -> Result<ImportPreview> {
        let path = Path::new(filename);
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let ingester = Ingester::new();
        let report = ingester
            .parse_content_report(extension, content)
            .with_context(|| format!("failed to preview imported content for {filename}"))?;
        let duplicates = self.duplicate_count(&report.bookmarks)?;
        Ok(build_import_preview_with_duplicates(
            path, &report, duplicates,
        ))
    }

    pub fn import_content_with_preview(
        &self,
        filename: &str,
        content: &str,
    ) -> Result<ImportSummary> {
        let preview = self.preview_import_content(filename, content)?;
        let imported_count = self.import_content(filename, content)?;
        Ok(ImportSummary {
            preview,
            imported_count,
        })
    }

    /// Dry-run preview for several files; parses everything, writes nothing.
    ///
    /// Duplicate counts use the same batch rules as the committed import: a
    /// row is skipped when its tweet URL or id is already in the archive or
    /// appeared earlier in the batch, including in an earlier file.
    pub fn preview_import_files(&self, paths: &[PathBuf]) -> Result<ImportBatchPreview> {
        if paths.is_empty() {
            anyhow::bail!("choose at least one file to import");
        }
        let mut parsed: Vec<Result<ParseReport, String>> = Vec::with_capacity(paths.len());
        for path in paths {
            match self.parse_import_file_report(path) {
                Ok(report) => parsed.push(Ok(report)),
                Err(error) => parsed.push(Err(format!("{error:#}"))),
            }
        }
        if !parsed.iter().any(|entry| entry.is_ok()) {
            let message = parsed
                .first()
                .and_then(|entry| entry.as_ref().err())
                .cloned()
                .unwrap_or_else(|| "no importable files".to_string());
            anyhow::bail!(message);
        }
        let parsed_slices: Vec<&[Bookmark]> = parsed
            .iter()
            .filter_map(|entry| {
                entry
                    .as_ref()
                    .ok()
                    .map(|report| report.bookmarks.as_slice())
            })
            .collect();
        let counts = self.batch_duplicate_counts(&parsed_slices)?;
        let mut counts = counts.into_iter();
        let mut files = Vec::with_capacity(paths.len());
        let mut total_parsed = 0usize;
        let mut total_duplicates = 0usize;
        let mut total_skipped = 0usize;
        for (path, entry) in paths.iter().zip(parsed) {
            match entry {
                Ok(report) => {
                    let duplicates = counts.next().unwrap_or(0);
                    total_parsed += report.bookmarks.len();
                    total_duplicates += duplicates;
                    total_skipped += report.rejected;
                    files.push(build_import_preview_with_duplicates(
                        path, &report, duplicates,
                    ));
                }
                Err(error) => {
                    let mut failed = import_error_preview(&source_label(path), file_format(path));
                    failed.error = Some(error);
                    files.push(failed);
                }
            }
        }
        Ok(ImportBatchPreview {
            files,
            total_parsed,
            total_duplicates,
            total_skipped,
        })
    }

    /// Import several files in ONE transaction (one history event).
    pub fn import_files(&self, paths: &[PathBuf]) -> Result<ImportBatchSummary> {
        self.import_files_with_progress(paths, &AtomicBool::new(false), |_| {})
    }

    /// Import several files with cooperative cancellation and progress ticks.
    ///
    /// Parsing happens file by file (so cancelling stops before the write),
    /// files that fail to parse are reported individually while the rest of the
    /// batch continues, and the dry-run duplicate estimate is computed with the
    /// same rules the insert uses — including duplicates inside the batch.
    pub fn import_files_with_progress(
        &self,
        paths: &[PathBuf],
        cancel: &AtomicBool,
        progress: impl Fn(ImportProgress),
    ) -> Result<ImportBatchSummary> {
        if paths.is_empty() {
            bail!("choose at least one file to import");
        }
        let total_files = paths.len();
        let mut parsed_files: Vec<(String, String, ParseReport)> = Vec::new();
        let mut failures: Vec<ImportFileResult> = Vec::new();
        let mut total_parsed = 0usize;

        for (index, path) in paths.iter().enumerate() {
            progress(ImportProgress {
                phase: ImportPhase::Reading,
                files_done: index,
                files_total: total_files,
                rows: total_parsed,
            });
            if cancel.load(Ordering::Relaxed) {
                return self.cancelled_batch_summary(parsed_files, failures, total_parsed);
            }
            match self.parse_import_file_report(path) {
                Ok(report) => {
                    total_parsed += report.bookmarks.len();
                    parsed_files.push((source_label(path), file_format(path), report));
                }
                Err(error) => {
                    failures.push(ImportFileResult {
                        source_label: source_label(path),
                        format: file_format(path),
                        parsed: 0,
                        skipped: 0,
                        skipped_samples: Vec::new(),
                        inserted: 0,
                        duplicates: 0,
                        error: Some(format!("{error:#}")),
                    });
                }
            }
            progress(ImportProgress {
                phase: ImportPhase::Reading,
                files_done: index + 1,
                files_total: total_files,
                rows: total_parsed,
            });
        }

        if parsed_files.is_empty() {
            return Ok(ImportBatchSummary {
                preview: ImportBatchPreview {
                    files: failures
                        .iter()
                        .map(|file| import_error_preview(&file.source_label, file.format.clone()))
                        .collect(),
                    total_parsed: 0,
                    total_duplicates: 0,
                    total_skipped: 0,
                },
                inserted: 0,
                duplicates: 0,
                skipped: 0,
                files: failures,
                history_id: None,
                cancelled: false,
            });
        }
        if cancel.load(Ordering::Relaxed) {
            return self.cancelled_batch_summary(parsed_files, failures, total_parsed);
        }

        // Duplicate estimate with the exact rules `INSERT OR IGNORE` applies:
        // conflicts on the existing archive or on an earlier row of this batch.
        let parsed_slices: Vec<&[Bookmark]> = parsed_files
            .iter()
            .map(|(_, _, report)| report.bookmarks.as_slice())
            .collect();
        let duplicate_counts = self.batch_duplicate_counts(&parsed_slices)?;
        let mut previews = Vec::with_capacity(parsed_files.len());
        let mut files = Vec::with_capacity(parsed_files.len() + failures.len());
        let mut batch = Vec::with_capacity(parsed_files.len());
        let mut total_duplicates = 0usize;
        let mut total_skipped = 0usize;
        for ((label, format, report), file_duplicates) in
            parsed_files.iter().zip(duplicate_counts.iter().copied())
        {
            total_duplicates += file_duplicates;
            total_skipped += report.rejected;
            previews.push(build_import_preview_with_duplicates(
                Path::new(label),
                report,
                file_duplicates,
            ));
            files.push(ImportFileResult {
                source_label: label.clone(),
                format: format.clone(),
                parsed: report.bookmarks.len(),
                skipped: report.rejected,
                skipped_samples: skipped_samples(&report.skipped),
                inserted: 0,
                duplicates: file_duplicates,
                error: None,
            });
            batch.push((label.clone(), report.bookmarks.clone()));
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(cancelled_summary(
                parsed_files,
                failures,
                total_parsed,
                &duplicate_counts,
            ));
        }
        progress(ImportProgress {
            phase: ImportPhase::Saving,
            files_done: total_files,
            files_total: total_files,
            rows: total_parsed,
        });
        // A cancel set by the Saving progress callback still lands before the
        // write begins (the insert is the write); after this point the batch
        // commits and is reported as not cancelled.
        if cancel.load(Ordering::Relaxed) {
            return Ok(cancelled_summary(
                parsed_files,
                failures,
                total_parsed,
                &duplicate_counts,
            ));
        }
        files.extend(failures);
        let outcome = self
            .db
            .insert_bookmarks_batch(&batch)
            .context("failed to store batch import")?;
        let mut parsed_index = 0usize;
        for file in files.iter_mut() {
            if file.error.is_some() {
                continue;
            }
            if let Some(parsed) = outcome.files.get(parsed_index) {
                file.inserted = parsed.inserted;
                file.duplicates = parsed.duplicates;
            }
            parsed_index += 1;
        }

        Ok(ImportBatchSummary {
            preview: ImportBatchPreview {
                files: previews,
                total_parsed,
                total_duplicates,
                total_skipped,
            },
            inserted: outcome.inserted,
            duplicates: outcome.duplicates,
            skipped: total_skipped,
            files,
            history_id: outcome.history_id,
            cancelled: false,
        })
    }

    fn parse_import_file_report(&self, path: &Path) -> Result<ParseReport> {
        let ingester = Ingester::new();
        ingester
            .parse_file_report(path)
            .with_context(|| format!("failed to parse import file at {}", path.display()))
    }

    /// Per-file duplicate counts for an ordered parsed batch, using the exact
    /// rules `INSERT OR IGNORE` applies: a row is a duplicate when its tweet
    /// URL or id is already in the archive or appeared earlier in the batch.
    ///
    /// Shared by the dry-run batch preview and the committed import so the two
    /// cannot disagree on cross-file repeats.
    fn batch_duplicate_counts(&self, files: &[&[Bookmark]]) -> Result<Vec<usize>> {
        let all_urls: Vec<String> = files
            .iter()
            .flat_map(|bookmarks| bookmarks.iter().map(|bookmark| bookmark.tweet_url.clone()))
            .collect();
        let all_ids: Vec<String> = files
            .iter()
            .flat_map(|bookmarks| bookmarks.iter().map(|bookmark| bookmark.id.clone()))
            .collect();
        let (existing_urls, existing_ids) = self
            .db
            .existing_bookmark_keys(&all_urls, &all_ids)
            .context("failed to count import duplicates")?;
        let mut seen_urls = HashSet::new();
        let mut seen_ids = HashSet::new();
        let mut counts = Vec::with_capacity(files.len());
        for bookmarks in files {
            let mut duplicates = 0usize;
            for bookmark in *bookmarks {
                if existing_urls.contains(&bookmark.tweet_url)
                    || existing_ids.contains(&bookmark.id)
                    || seen_urls.contains(&bookmark.tweet_url)
                    || seen_ids.contains(&bookmark.id)
                {
                    duplicates += 1;
                }
                seen_urls.insert(bookmark.tweet_url.clone());
                seen_ids.insert(bookmark.id.clone());
            }
            counts.push(duplicates);
        }
        Ok(counts)
    }

    /// Dry-run duplicate count using the insert's conflict rules.
    fn duplicate_count(&self, bookmarks: &[Bookmark]) -> Result<usize> {
        let counts = self.batch_duplicate_counts(&[bookmarks])?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    /// A cancelled batch summary with the same truthful duplicate estimate as
    /// the dry-run preview. Parsed files are counted with the shared batch
    /// rules; failed files are passed separately and included once.
    fn cancelled_batch_summary(
        &self,
        parsed_files: Vec<(String, String, ParseReport)>,
        failures: Vec<ImportFileResult>,
        total_parsed: usize,
    ) -> Result<ImportBatchSummary> {
        let parsed_slices: Vec<&[Bookmark]> = parsed_files
            .iter()
            .map(|(_, _, report)| report.bookmarks.as_slice())
            .collect();
        let duplicate_counts = self.batch_duplicate_counts(&parsed_slices)?;
        Ok(cancelled_summary(
            parsed_files,
            failures,
            total_parsed,
            &duplicate_counts,
        ))
    }
}

fn cancelled_summary(
    parsed_files: Vec<(String, String, ParseReport)>,
    failures: Vec<ImportFileResult>,
    total_parsed: usize,
    duplicate_counts: &[usize],
) -> ImportBatchSummary {
    let mut previews = Vec::with_capacity(parsed_files.len());
    let mut files = Vec::with_capacity(parsed_files.len() + failures.len());
    let mut total_duplicates = 0usize;
    let mut total_skipped = 0usize;
    for (index, (label, format, report)) in parsed_files.iter().enumerate() {
        let duplicates = duplicate_counts.get(index).copied().unwrap_or(0);
        total_duplicates += duplicates;
        total_skipped += report.rejected;
        previews.push(build_import_preview_with_duplicates(
            Path::new(label),
            report,
            duplicates,
        ));
        files.push(ImportFileResult {
            source_label: label.clone(),
            format: format.clone(),
            parsed: report.bookmarks.len(),
            skipped: report.rejected,
            skipped_samples: skipped_samples(&report.skipped),
            inserted: 0,
            duplicates,
            error: None,
        });
    }
    files.extend(failures);
    ImportBatchSummary {
        preview: ImportBatchPreview {
            files: previews,
            total_parsed,
            total_duplicates,
            total_skipped,
        },
        inserted: 0,
        duplicates: 0,
        skipped: total_skipped,
        files,
        history_id: None,
        cancelled: true,
    }
}

pub(super) fn source_label(path: &Path) -> String {
    path.file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("bookmark export")
        .to_string()
}

pub(super) fn file_format(path: &Path) -> String {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown")
        .to_ascii_uppercase();
    if extension == "ZIP" {
        "X ARCHIVE".to_string()
    } else {
        extension
    }
}
