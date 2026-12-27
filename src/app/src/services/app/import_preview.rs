use super::import::file_format;
use crate::types::{ImportPreview, ImportPreviewItem, ImportSkippedRow};
use eterea_core::{ParseReport, SkippedRow};
use std::path::Path;

/// Rejected-row samples carried into previews and results. The parser already
/// bounds its sample to this size; the skipped count stays exact past the cap.
const MAX_SKIPPED_SAMPLES: usize = 20;
/// A defensive bound for untrusted reasons carried in preview types.
const MAX_SKIPPED_REASON_CHARS: usize = 240;

pub(super) fn build_import_preview_with_duplicates(
    path: &Path,
    report: &ParseReport,
    duplicate_count: usize,
) -> ImportPreview {
    let source_label = path
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("bookmark export")
        .to_string();
    let format = file_format(path);
    let sample = report
        .bookmarks
        .iter()
        .take(5)
        .map(|bookmark| ImportPreviewItem {
            author_handle: bookmark.author_handle.clone(),
            content: preview_content(&bookmark.content),
            tag_count: bookmark.tags.len(),
            has_media: !bookmark.media.is_empty(),
        })
        .collect();

    ImportPreview {
        source_label,
        format,
        bookmark_count: report.bookmarks.len(),
        duplicate_count,
        skipped: report.rejected,
        skipped_samples: skipped_samples(&report.skipped),
        sample,
        duplicate_policy:
            "Existing tweet URLs and ids are skipped, including repeats inside the file; a failed parse or write leaves the archive unchanged."
                .to_string(),
        error: None,
    }
}

/// Convert the parser's bounded rejected-row samples into the app's transport
/// type, re-applying the character bound so the preview contract holds even if
/// a future parser forgets it.
pub(super) fn skipped_samples(rows: &[SkippedRow]) -> Vec<ImportSkippedRow> {
    rows.iter()
        .take(MAX_SKIPPED_SAMPLES)
        .map(|row| ImportSkippedRow {
            location: row.location.clone(),
            reason: bounded_reason(&row.reason),
        })
        .collect()
}

fn bounded_reason(reason: &str) -> String {
    let mut chars = reason.chars();
    let bounded: String = chars.by_ref().take(MAX_SKIPPED_REASON_CHARS).collect();
    if chars.next().is_some() {
        format!("{bounded}…")
    } else {
        bounded
    }
}

/// Preview placeholder for a file the batch could not parse.
pub(super) fn import_error_preview(source_label: &str, format: String) -> ImportPreview {
    ImportPreview {
        source_label: source_label.to_string(),
        format,
        bookmark_count: 0,
        duplicate_count: 0,
        skipped: 0,
        skipped_samples: Vec::new(),
        sample: Vec::new(),
        duplicate_policy: "This file could not be parsed; nothing from it was imported."
            .to_string(),
        error: Some("could not parse this file".to_string()),
    }
}

fn preview_content(content: &str) -> String {
    const LIMIT: usize = 140;
    let mut preview: String = content.chars().take(LIMIT).collect();
    if content.chars().count() > LIMIT {
        preview.push('…');
    }
    preview
}
