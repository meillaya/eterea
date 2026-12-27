use super::AppServices;
use crate::types::{BookmarkQuery, TrashRestoreOutcome};
use chrono::{DateTime, Local, LocalResult, NaiveDate, TimeZone, Utc};
use tempfile::NamedTempFile;

fn sample_json() -> &'static str {
    include_str!("../../../../../fixtures/import/bookmarks.json")
}

fn local_boundary(date: NaiveDate, end_of_day: bool) -> DateTime<Utc> {
    let naive = if end_of_day {
        date.and_hms_opt(23, 59, 59)
    } else {
        date.and_hms_opt(0, 0, 0)
    }
    .expect("date boundary should be valid");

    let local = match Local.from_local_datetime(&naive) {
        LocalResult::Single(boundary) => boundary,
        LocalResult::Ambiguous(earliest, latest) => {
            if end_of_day {
                latest
            } else {
                earliest
            }
        }
        LocalResult::None => panic!("local timezone could not represent boundary"),
    };

    local.with_timezone(&Utc)
}

#[test]
fn imports_content_and_surfaces_stats() {
    let services = AppServices::open_memory().expect("in-memory services should open");

    let imported = services
        .import_content("sample.json", sample_json())
        .expect("json import should succeed");
    assert!(imported > 0, "expected imported bookmarks");

    let stats = services.stats().expect("stats should load");
    assert!(stats.total_bookmarks >= imported as i64);
    assert!(stats.unique_authors > 0);
}

#[test]
fn filters_bookmarks_by_query_and_tag() {
    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("sample.json", sample_json())
        .expect("json import should succeed");

    let first_page = services
        .query_bookmarks(&BookmarkQuery {
            query: Some("rust".to_string()),
            limit: 20,
            ..BookmarkQuery::default()
        })
        .expect("query should succeed");
    assert!(
        !first_page.items.is_empty(),
        "expected at least one rust result"
    );

    let tagged = services
        .query_bookmarks(&BookmarkQuery {
            tag: first_page.items[0].tags.first().cloned(),
            limit: 20,
            ..BookmarkQuery::default()
        })
        .expect("tag query should succeed");
    assert!(!tagged.items.is_empty(), "expected tagged results");
}

#[test]
fn persists_to_disk_for_restart_like_workflow() {
    let file = NamedTempFile::new().expect("temp file should exist");
    let path = file.path().to_path_buf();
    drop(file);

    {
        let services = AppServices::open(&path).expect("disk-backed services should open");
        services
            .import_content("sample.json", sample_json())
            .expect("json import should succeed");
    }

    let reopened = AppServices::open(&path).expect("reopened services should open");
    let page = reopened.list_bookmarks(0, 20).expect("page should load");
    assert!(
        !page.items.is_empty(),
        "expected persisted bookmarks after reopen"
    );
}

#[test]
fn filters_by_author_date_and_media_and_supports_delete() {
    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("sample.json", sample_json())
        .expect("json import should succeed");

    let seed_page = services
        .list_bookmarks(0, 200)
        .expect("seed page should load");
    let target = seed_page
        .items
        .iter()
        .find(|bookmark| !bookmark.media.is_empty())
        .cloned()
        .expect("expected at least one bookmark with media");

    let date = target.tweeted_at.with_timezone(&Local).date_naive();
    let from = local_boundary(date, false).to_rfc3339();
    let to = local_boundary(date, true).to_rfc3339();

    let filtered = services
        .query_bookmarks(&BookmarkQuery {
            author: Some(target.author_handle.clone()),
            from_date: Some(from),
            to_date: Some(to),
            has_media: Some(true),
            limit: 200,
            ..BookmarkQuery::default()
        })
        .expect("compound query should succeed");

    assert!(
        filtered
            .items
            .iter()
            .any(|bookmark| bookmark.id == target.id),
        "expected the target bookmark to remain visible under combined filters"
    );
    assert!(
        filtered
            .items
            .iter()
            .all(|bookmark| bookmark.author_handle == target.author_handle),
        "expected author filter to be respected"
    );
    assert!(
        filtered
            .items
            .iter()
            .all(|bookmark| !bookmark.media.is_empty()),
        "expected media filter to be respected"
    );

    let deleted = services
        .delete_bookmark(&target.id)
        .expect("delete should succeed");
    assert!(deleted, "expected the bookmark to be deleted");

    let after_delete = services
        .list_bookmarks(0, 200)
        .expect("page should load after delete");
    assert!(
        after_delete
            .items
            .iter()
            .all(|bookmark| bookmark.id != target.id),
        "expected the deleted bookmark to disappear from the library"
    );
    assert_eq!(after_delete.total, seed_page.total - 1);
}

#[test]
fn cancelling_import_before_the_write_reports_cancelled_and_writes_nothing() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    let services = AppServices::open_memory().expect("in-memory services should open");
    let mut file = tempfile::Builder::new()
        .suffix(".json")
        .tempfile()
        .expect("temp file");
    file.write_all(sample_json().as_bytes()).unwrap();

    let cancel = AtomicBool::new(true);
    let ticks = std::cell::RefCell::new(Vec::new());
    let summary = services
        .import_files_with_progress(&[file.path().to_path_buf()], &cancel, |tick| {
            ticks.borrow_mut().push(tick)
        })
        .expect("cancelled import returns a summary, not an error");

    assert!(summary.cancelled);
    assert_eq!(summary.inserted, 0);
    assert_eq!(summary.duplicates, 0);
    assert!(summary.history_id.is_none());
    assert!(
        !ticks.borrow().is_empty(),
        "progress should be reported before the cancel"
    );
}

#[test]
fn import_progress_reports_reading_then_saving() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    let services = AppServices::open_memory().expect("in-memory services should open");
    let mut file = tempfile::Builder::new()
        .suffix(".json")
        .tempfile()
        .expect("temp file");
    file.write_all(sample_json().as_bytes()).unwrap();

    let cancel = AtomicBool::new(false);
    let ticks = std::cell::RefCell::new(Vec::new());
    let summary = services
        .import_files_with_progress(&[file.path().to_path_buf()], &cancel, |tick| {
            ticks.borrow_mut().push(tick)
        })
        .expect("import should succeed");

    assert!(!summary.cancelled);
    assert!(summary.inserted > 0);
    let ticks = ticks.borrow();
    assert!(ticks
        .iter()
        .any(|tick| tick.phase == crate::types::ImportPhase::Reading));
    assert!(ticks
        .iter()
        .any(|tick| tick.phase == crate::types::ImportPhase::Saving));
    let last = ticks.last().expect("ticks");
    assert!(last.rows >= summary.inserted);
}

#[test]
fn malformed_json_and_csv_rows_are_reported_and_good_rows_import() {
    let services = AppServices::open_memory().expect("in-memory services should open");
    let json = r#"[
        {"tweet_url":"https://x.com/ada/status/6001","full_text":"first","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"ada","name":"Ada"},
        {"tweet_url":"https://x.com/ada/status/6002","screen_name":"ada","name":"Ada"},
        {"tweet_url":"https://x.com/ada/status/6003","full_text":"second","tweeted_at":"2024-05-01T11:00:00Z","screen_name":"ada","name":"Ada"}
    ]"#;

    let preview = services
        .preview_import_content("rows.json", json)
        .expect("mixed JSON preview should parse");
    assert_eq!(preview.bookmark_count, 2, "only good rows are parsed rows");
    assert_eq!(preview.skipped, 1);
    assert_eq!(preview.skipped_samples.len(), 1);
    assert_eq!(preview.skipped_samples[0].location, "entry 1");
    assert!(
        preview.skipped_samples[0].reason.contains("Missing date"),
        "reason should explain the skip: {}",
        preview.skipped_samples[0].reason
    );

    let summary = services
        .import_content_with_preview("rows.json", json)
        .expect("mixed JSON import should succeed");
    assert_eq!(summary.imported_count, 2, "good rows still import");
    assert_eq!(summary.preview.bookmark_count, preview.bookmark_count);
    assert_eq!(summary.preview.skipped, preview.skipped);
    assert_eq!(summary.preview.skipped_samples, preview.skipped_samples);
    assert_eq!(
        services
            .list_bookmarks(0, 10)
            .expect("feed should load")
            .total,
        2
    );

    let csv = r#"Tweet Date,Posted By,Profile Pic,Profile URL,Handle,Tweet URL,Content,Tags,Comments,Media
"02:51 PM, May 01, 2024",Ada,,,ada,https://x.com/ada/status/6101,first,,,
not-a-date,Bad,,,bad,https://x.com/bad/status/6102,malformed,,,
"03:10 PM, May 02, 2024",Bea,,,bea,https://x.com/bea/status/6103,second,,,
"#;
    let csv_services = AppServices::open_memory().expect("in-memory services should open");
    let csv_preview = csv_services
        .preview_import_content("rows.csv", csv)
        .expect("mixed CSV preview should parse");
    assert_eq!(
        csv_preview.bookmark_count, 2,
        "only good rows are parsed rows"
    );
    assert_eq!(csv_preview.skipped, 1);
    assert_eq!(csv_preview.skipped_samples.len(), 1);
    assert_eq!(csv_preview.skipped_samples[0].location, "row 3");
    assert!(
        csv_preview.skipped_samples[0]
            .reason
            .contains("Could not parse date"),
        "reason should explain the skip: {}",
        csv_preview.skipped_samples[0].reason
    );

    let csv_summary = csv_services
        .import_content_with_preview("rows.csv", csv)
        .expect("mixed CSV import should succeed");
    assert_eq!(csv_summary.imported_count, 2, "good rows still import");
    assert_eq!(csv_summary.preview.skipped, csv_preview.skipped);
    assert_eq!(
        csv_summary.preview.skipped_samples,
        csv_preview.skipped_samples
    );
    assert_eq!(
        csv_services
            .list_bookmarks(0, 10)
            .expect("feed should load")
            .total,
        2
    );
}

#[test]
fn malformed_zip_entry_is_reported_while_good_entries_import() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("archive.zip");
    let good_one = r#"window.YTD.bookmark.part0 = [{"bookmark": {"tweetId":"7101","createdAt":"2024-08-25T10:52:35.000Z","screen_name":"zipone","name":"Zip One","full_text":"kept one","expandedUrl":"https://x.com/zipone/status/7101"}}];"#;
    let good_two = r#"window.YTD.bookmark.part0 = [{"bookmark": {"tweetId":"7102","createdAt":"2024-08-26T10:52:35.000Z","screen_name":"ziptwo","name":"Zip Two","full_text":"kept two","expandedUrl":"https://x.com/ziptwo/status/7102"}}];"#;
    let broken = "window.YTD.tweets.part0 = K];[";
    let zip = stored_zip(&[
        ("data/bookmark-one.js", good_one),
        ("data/broken.js", broken),
        ("data/bookmark-two.js", good_two),
    ]);
    std::fs::write(&archive, zip).expect("zip fixture should write");

    let services = AppServices::open_memory().expect("in-memory services should open");
    let preview = services
        .preview_import_file(&archive)
        .expect("zip preview should parse");
    assert_eq!(preview.bookmark_count, 2);
    assert_eq!(preview.skipped, 1);
    assert_eq!(preview.skipped_samples.len(), 1);
    assert!(
        preview.skipped_samples[0]
            .location
            .contains("data/broken.js"),
        "the skipped sample should name the entry: {}",
        preview.skipped_samples[0].location
    );

    let batch_preview = services
        .preview_import_files(std::slice::from_ref(&archive))
        .expect("zip batch preview should parse");
    assert_eq!(batch_preview.total_parsed, 2);
    assert_eq!(batch_preview.total_skipped, 1);
    assert_eq!(
        batch_preview.files[0].bookmark_count,
        preview.bookmark_count
    );
    assert_eq!(batch_preview.files[0].skipped, preview.skipped);
    assert_eq!(
        batch_preview.files[0].skipped_samples,
        preview.skipped_samples
    );

    let summary = services
        .import_files(std::slice::from_ref(&archive))
        .expect("zip import should succeed");
    assert!(!summary.cancelled);
    assert_eq!(summary.inserted, 2, "good entries still import");
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.preview.total_skipped, 1);
    assert_eq!(summary.preview.files[0].skipped, preview.skipped);
    assert_eq!(summary.files[0].parsed, preview.bookmark_count);
    assert_eq!(summary.files[0].inserted, 2);
    assert_eq!(summary.files[0].skipped, preview.skipped);
    assert_eq!(summary.files[0].skipped_samples, preview.skipped_samples);
    assert_eq!(
        services
            .list_bookmarks(0, 10)
            .expect("feed should load")
            .total,
        2
    );

    // The single-tool path still imports the good rows and keeps its count.
    let single = AppServices::open_memory().expect("in-memory services should open");
    assert_eq!(single.import_file(&archive).expect("zip import"), 2);
    assert_eq!(
        single
            .list_bookmarks(0, 10)
            .expect("feed should load")
            .total,
        2
    );
}

#[test]
fn batch_preview_and_commit_agree_on_per_file_skipped_counts() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mixed = dir.path().join("mixed.json");
    let clean = dir.path().join("clean.json");
    std::fs::write(
        &mixed,
        r#"[
            {"tweet_url":"https://x.com/batch/status/7201","full_text":"kept","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"batch","name":"Batch"},
            {"tweet_url":"https://x.com/batch/status/7202","screen_name":"batch","name":"Batch"}
        ]"#,
    )
    .expect("mixed fixture writes");
    std::fs::write(
        &clean,
        r#"[
            {"tweet_url":"https://x.com/batch/status/7203","full_text":"clean","tweeted_at":"2024-05-01T11:00:00Z","screen_name":"batch","name":"Batch"}
        ]"#,
    )
    .expect("clean fixture writes");

    let services = AppServices::open_memory().expect("in-memory services should open");
    let preview = services
        .preview_import_files(&[mixed.clone(), clean.clone()])
        .expect("batch preview should parse");
    assert_eq!(preview.total_parsed, 2);
    assert_eq!(preview.total_skipped, 1);
    assert_eq!(preview.files[0].skipped, 1);
    assert_eq!(preview.files[0].skipped_samples.len(), 1);
    assert_eq!(preview.files[1].skipped, 0);
    assert!(preview.files[1].skipped_samples.is_empty());

    let summary = services
        .import_files(&[mixed, clean])
        .expect("batch import should succeed");
    assert_eq!(summary.inserted, 2);
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.preview.total_parsed, preview.total_parsed);
    assert_eq!(summary.preview.total_skipped, preview.total_skipped);
    assert_eq!(summary.preview.files[0].skipped, preview.files[0].skipped);
    assert_eq!(summary.preview.files[1].skipped, preview.files[1].skipped);
    assert_eq!(summary.files[0].parsed, preview.files[0].bookmark_count);
    assert_eq!(summary.files[0].skipped, preview.files[0].skipped);
    assert_eq!(
        summary.files[0].skipped_samples,
        preview.files[0].skipped_samples
    );
    assert_eq!(summary.files[1].skipped, 0);
    assert_eq!(summary.files[1].inserted, 1);
}

#[test]
fn skipped_samples_are_bounded_while_the_count_stays_exact() {
    let rows: Vec<String> = (0..25)
        .map(|index| {
            format!(
                r#"{{"tweet_url":"https://x.com/a/status/{index}","screen_name":"a","name":"A"}}"#
            )
        })
        .collect();
    let json = format!("[{}]", rows.join(","));
    let services = AppServices::open_memory().expect("in-memory services should open");

    let preview = services
        .preview_import_content("many.json", &json)
        .expect("preview should parse");
    assert_eq!(preview.bookmark_count, 0);
    assert_eq!(preview.skipped, 25);
    assert!(!preview.skipped_samples.is_empty());
    assert!(
        preview.skipped_samples.len() <= 20,
        "the carried sample stays bounded: {}",
        preview.skipped_samples.len()
    );
    assert!(
        preview
            .skipped_samples
            .iter()
            .all(|sample| sample.reason.chars().count() <= 241),
        "each skipped reason stays bounded"
    );
}

#[test]
fn import_report_types_deserialize_without_the_new_skipped_fields() {
    let preview: crate::types::ImportPreview = serde_json::from_str(
        r#"{"source_label":"old.json","format":"JSON","bookmark_count":2,"sample":[],"duplicate_policy":"existing policy"}"#,
    )
    .expect("legacy preview JSON should deserialize");
    assert_eq!(preview.skipped, 0);
    assert!(preview.skipped_samples.is_empty());
    assert_eq!(preview.duplicate_count, 0);

    let result: crate::types::ImportFileResult = serde_json::from_str(
        r#"{"source_label":"old.json","format":"JSON","parsed":2,"inserted":2,"duplicates":0}"#,
    )
    .expect("legacy file result JSON should deserialize");
    assert_eq!(result.skipped, 0);
    assert!(result.skipped_samples.is_empty());

    let batch: crate::types::ImportBatchPreview =
        serde_json::from_str(r#"{"files":[],"total_parsed":0,"total_duplicates":0}"#)
            .expect("legacy batch preview JSON should deserialize");
    assert_eq!(batch.total_skipped, 0);

    let summary: crate::types::ImportBatchSummary = serde_json::from_str(
        r#"{"preview":{"files":[],"total_parsed":0,"total_duplicates":0},"inserted":0,"duplicates":0,"files":[],"history_id":null}"#,
    )
    .expect("legacy batch summary JSON should deserialize");
    assert_eq!(summary.skipped, 0);
}

#[test]
fn preview_duplicate_count_matches_the_committed_duplicates() {
    let services = AppServices::open_memory().expect("in-memory services should open");
    let json = r#"[
        {"tweet_url":"https://x.com/a/status/1","full_text":"first copy","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"a","name":"A"},
        {"tweet_url":"https://x.com/a/status/1","full_text":"duplicate inside the file","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"a","name":"A"},
        {"tweet_url":"https://x.com/a/status/2","full_text":"new post","tweeted_at":"2024-05-01T11:00:00Z","screen_name":"a","name":"A"}
    ]"#;
    let preview = services
        .preview_import_content("batch.json", json)
        .expect("preview should parse");
    assert_eq!(preview.bookmark_count, 3);
    assert_eq!(
        preview.duplicate_count, 1,
        "the repeated tweet URL inside the file must be counted as a duplicate"
    );

    let summary = services
        .import_content_with_preview("batch.json", json)
        .expect("import should succeed");
    assert_eq!(summary.imported_count, 2);
    assert_eq!(
        summary.imported_count + summary.preview.duplicate_count,
        preview.bookmark_count
    );
}

#[test]
fn batch_preview_counts_cross_file_duplicates_like_the_commit() {
    let services = AppServices::open_memory().expect("in-memory services should open");
    let json = r#"[
        {"tweet_url":"https://x.com/batch/status/9001","full_text":"new in both files","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"batch","name":"Batch"}
    ]"#;
    let dir = tempfile::tempdir().expect("temp dir");
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.json");
    std::fs::write(&first, json).expect("first fixture writes");
    std::fs::write(&second, json).expect("second fixture writes");

    // The same file selected twice, then two files carrying the same new URL:
    // the second copy is a duplicate in both cases.
    let repeated = services
        .preview_import_files(&[first.clone(), first.clone()])
        .expect("preview should parse");
    assert_eq!(repeated.total_parsed, 2);
    assert_eq!(repeated.total_duplicates, 1);
    assert_eq!(repeated.files[0].duplicate_count, 0);
    assert_eq!(repeated.files[1].duplicate_count, 1);

    let across_files = services
        .preview_import_files(&[first.clone(), second.clone()])
        .expect("preview should parse");
    assert_eq!(across_files.total_parsed, 2);
    assert_eq!(across_files.total_duplicates, 1);
    assert_eq!(across_files.files[0].duplicate_count, 0);
    assert_eq!(across_files.files[1].duplicate_count, 1);

    let summary = services
        .import_files(&[first, second])
        .expect("import should succeed");
    assert_eq!(summary.inserted, 1);
    assert_eq!(summary.duplicates, 1);
    assert_eq!(
        summary.preview.total_duplicates, across_files.total_duplicates,
        "preview and commit must report the same cross-file duplicate total"
    );
    assert_eq!(summary.files[0].inserted, 1);
    assert_eq!(summary.files[1].duplicates, 1);
}

#[test]
fn cancelled_reading_summary_counts_each_file_once_with_truthful_duplicates() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    let services = AppServices::open_memory().expect("in-memory services should open");
    let dir = tempfile::tempdir().expect("temp dir");
    let bad = dir.path().join("bad.json");
    let good = dir.path().join("good.json");
    std::fs::write(&bad, "this is not json").expect("bad fixture writes");
    let mut good_file = std::fs::File::create(&good).expect("good fixture creates");
    good_file
        .write_all(
            br#"[
                {"tweet_url":"https://x.com/batch/status/9201","full_text":"first","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"batch","name":"Batch"},
                {"tweet_url":"https://x.com/batch/status/9201","full_text":"second copy","tweeted_at":"2024-05-01T10:00:00Z","screen_name":"batch","name":"Batch"}
            ]"#,
        )
        .expect("good fixture writes");

    let cancel = AtomicBool::new(false);
    let summary = services
        .import_files_with_progress(&[bad.clone(), good.clone()], &cancel, |tick| {
            // Cancel after both files were read but before the write.
            if tick.phase == crate::types::ImportPhase::Reading && tick.files_done == 2 {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        })
        .expect("a cancelled import returns a summary");

    assert!(summary.cancelled);
    assert_eq!(summary.inserted, 0);
    assert_eq!(summary.history_id, None);
    assert_eq!(
        summary.files.len(),
        2,
        "one failed and one parsed result, never the parsed file twice"
    );
    let failed = summary
        .files
        .iter()
        .filter(|file| file.error.is_some())
        .count();
    assert_eq!(failed, 1, "the failed file is reported once");
    let parsed: Vec<_> = summary
        .files
        .iter()
        .filter(|file| file.error.is_none())
        .collect();
    assert_eq!(parsed.len(), 1, "the parsed file is reported once");
    assert_eq!(parsed[0].source_label, "good.json");
    assert_eq!(parsed[0].parsed, 2);
    assert_eq!(parsed[0].inserted, 0);
    assert_eq!(
        parsed[0].duplicates, 1,
        "the repeat inside the file is a truthful duplicate count"
    );

    assert_eq!(summary.preview.files.len(), 1);
    assert_eq!(summary.preview.files[0].duplicate_count, 1);
    assert_eq!(summary.preview.total_parsed, 2);
    assert_eq!(summary.preview.total_duplicates, 1);
    assert_eq!(
        services.list_bookmarks(0, 10).expect("feed").total,
        0,
        "nothing was written before cancellation"
    );
}

#[test]
fn cancelling_from_the_saving_tick_still_prevents_the_write() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    let services = AppServices::open_memory().expect("in-memory services should open");
    let mut file = tempfile::Builder::new()
        .suffix(".json")
        .tempfile()
        .expect("temp file");
    file.write_all(sample_json().as_bytes()).unwrap();

    let cancel = AtomicBool::new(false);
    let ticks = std::cell::RefCell::new(Vec::new());
    let summary = services
        .import_files_with_progress(&[file.path().to_path_buf()], &cancel, |tick| {
            ticks.borrow_mut().push(tick);
            if tick.phase == crate::types::ImportPhase::Saving {
                // The Saving tick is before the insert: a cancel here must
                // still win, and the summary must report the cancelled batch.
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        })
        .expect("a cancelled import returns a summary");

    assert!(
        ticks
            .borrow()
            .iter()
            .any(|tick| tick.phase == crate::types::ImportPhase::Saving),
        "the Saving tick was reached before the cancel"
    );
    assert!(summary.cancelled);
    assert_eq!(summary.inserted, 0);
    assert_eq!(summary.duplicates, 0);
    assert_eq!(summary.history_id, None);
    assert_eq!(summary.preview.total_parsed, 3);
    assert_eq!(
        services.list_bookmarks(0, 10).expect("feed").total,
        0,
        "a cancel at the Saving tick lands before the write"
    );
}

#[test]
fn trash_restore_outcome_distinguishes_missing_conflict_and_restored() {
    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("bookmarks.json", sample_json())
        .expect("fixture import");
    let target = services.list_bookmarks(0, 10).expect("feed").items[0]
        .id
        .clone();

    assert!(
        matches!(
            services
                .restore_trash(i64::MAX / 2)
                .expect("missing trash id is a typed outcome"),
            TrashRestoreOutcome::NotFound
        ),
        "an unknown trash id is not-found"
    );

    assert!(services.delete_bookmark(&target).expect("delete"));
    let (entries, _total) = services.trash_list(0, 10).expect("trash list");
    let trash_id = entries[0].id;
    let outcome = services.restore_trash(trash_id).expect("restore");
    let TrashRestoreOutcome::Restored(bookmark) = outcome else {
        panic!("expected restored, got {outcome:?}");
    };
    assert_eq!(bookmark.id, target);

    // Delete again, then re-import the post so the trash entry conflicts with
    // a live row. The restore must report already-present and keep the row.
    assert!(services.delete_bookmark(&target).expect("second delete"));
    services
        .import_content("bookmarks.json", sample_json())
        .expect("re-import");
    let (entries, _total) = services.trash_list(0, 10).expect("trash list");
    let conflict_id = entries[0].id;
    let outcome = services
        .restore_trash(conflict_id)
        .expect("conflict restore");
    assert_eq!(
        outcome,
        TrashRestoreOutcome::AlreadyPresent {
            bookmark_id: target.clone()
        }
    );
    assert_eq!(services.trash_count().expect("trash count"), 1);
    // "restore last deleted" selects the same conflicting entry.
    assert_eq!(
        services.restore_deleted().expect("restore latest"),
        TrashRestoreOutcome::AlreadyPresent {
            bookmark_id: target.clone()
        }
    );

    assert_eq!(services.empty_trash().expect("empty trash"), 1);
    assert_eq!(
        services.restore_deleted().expect("empty restore"),
        TrashRestoreOutcome::NotFound
    );
}

#[test]
fn undo_latest_exposes_skipped_counts_for_conflicting_restores() {
    use crate::types::HistoryKind;

    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("bookmarks.json", sample_json())
        .expect("fixture import");
    let target = services.list_bookmarks(0, 10).expect("feed").items[0]
        .id
        .clone();
    assert!(services.delete_bookmark(&target).expect("delete"));

    // Restore the post from the trash without creating a newer history event,
    // so the delete event is still the newest undoable action.
    let (entries, _total) = services.trash_list(0, 10).expect("trash list");
    let outcome = services
        .restore_trash(entries[0].id)
        .expect("restore from trash");
    assert!(matches!(outcome, TrashRestoreOutcome::Restored(_)));

    let undo = services.undo_latest().expect("undo latest");
    assert_eq!(undo.kind, Some(HistoryKind::Delete));
    assert_eq!(undo.affected, 0, "the post is already live");
    assert_eq!(undo.skipped, 1, "the conflict is counted");
    assert_eq!(undo.skipped_ids, vec![target]);
}

#[test]
fn restoring_a_backup_snapshots_the_current_archive_first() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("bookmarks.db");
    let mut services = AppServices::open(&archive).expect("disk-backed services should open");
    let imported = services
        .import_content("sample.json", sample_json())
        .expect("json import should succeed");
    assert_eq!(imported, 3);

    // Five copies fill the backup pool; the next snapshot prunes the oldest.
    for _ in 0..5 {
        services.backup_now().expect("manual backup");
    }
    let backups = services.backup_list().expect("backup list");
    assert_eq!(backups.len(), 5);
    let chosen = std::path::PathBuf::from(backups.last().expect("oldest backup").path.clone());

    let page = services.list_bookmarks(0, 10).expect("seed page");
    let target = page.items[0].id.clone();
    assert!(services.delete_bookmark(&target).expect("delete"));
    assert_eq!(
        services.list_bookmarks(0, 10).expect("page").total,
        2,
        "the live archive now differs from every backup"
    );
    let known: std::collections::HashSet<String> =
        backups.iter().map(|backup| backup.path.clone()).collect();

    let summary = services
        .restore_backup(&chosen)
        .expect("restore should succeed even when the snapshot prunes the chosen copy");
    assert_eq!(summary.bookmarks, 3, "the chosen backup was restored");

    let after = services.backup_list().expect("backup list after restore");
    let safety = after
        .iter()
        .find(|backup| !known.contains(&backup.path))
        .expect("restore must write a safety snapshot of the live archive");
    let snapshot =
        AppServices::open(std::path::Path::new(&safety.path)).expect("safety snapshot opens");
    assert_eq!(
        snapshot.list_bookmarks(0, 10).expect("snapshot page").total,
        2,
        "the safety snapshot holds the pre-restore archive"
    );
}

#[test]
fn a_failed_restore_still_snapshots_the_current_archive() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("bookmarks.db");
    let mut services = AppServices::open(&archive).expect("disk-backed services should open");
    services
        .import_content("sample.json", sample_json())
        .expect("json import should succeed");
    let before = services.backup_list().expect("backup list");

    let error = services
        .restore_backup(&dir.path().join("not-a-backup.db"))
        .expect_err("a missing backup cannot be restored");
    assert!(
        error.to_string().to_lowercase().contains("backup"),
        "unexpected restore error: {error}"
    );
    let after = services
        .backup_list()
        .expect("backup list after failed restore");
    assert_eq!(
        after.len(),
        before.len() + 1,
        "the failed restore still wrote one safety snapshot"
    );
    let safety = after
        .iter()
        .find(|backup| !before.iter().any(|old| old.path == backup.path))
        .expect("new safety snapshot");
    let snapshot =
        AppServices::open(std::path::Path::new(&safety.path)).expect("safety snapshot opens");
    assert_eq!(
        snapshot.list_bookmarks(0, 10).expect("snapshot page").total,
        3,
        "the failed restore left the current archive in a snapshot"
    );
}

#[test]
fn saved_searches_persist_dedupe_and_delete() {
    use crate::types::FilterSpec;

    let services = AppServices::open_memory().expect("in-memory services should open");
    let spec = FilterSpec {
        tags: vec!["books".to_string()],
        unread_only: true,
        ..FilterSpec::default()
    };
    let stored = services.save_search("Night reading", spec.clone()).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "Night reading");

    // Re-saving under a different case replaces instead of duplicating.
    let replaced = services.save_search("night reading", spec.clone()).unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(services.saved_searches().unwrap().len(), 1);

    assert!(services.save_search("", spec.clone()).is_err());
    assert!(services
        .save_search("empty", FilterSpec::default())
        .is_err());

    let remaining = services.delete_saved_search("NIGHT READING").unwrap();
    assert!(remaining.is_empty());
}

#[test]
fn composed_filters_query_the_archive() {
    use crate::types::{BookmarkQuery, FilterSpec};

    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("sample.json", sample_json())
        .expect("json import should succeed");
    let spec = FilterSpec {
        query: Some("rust".to_string()),
        ..FilterSpec::default()
    };
    let query = spec.to_query(0, 20);
    let page = services
        .query_bookmarks(&BookmarkQuery { limit: 20, ..query })
        .expect("composed query should succeed");
    assert!(page.total > 0, "fixture should match a rust query");
    assert!(FilterSpec::default().is_empty());
}

/// Three posts, one image each, so the gallery has three distinct tiles.
fn gallery_json() -> &'static str {
    r#"[
      {"bookmark_date":"2026-05-01T12:00:00.000Z","profile_image_url_https":"https://example.com/a.png",
       "screen_name":"ada","name":"Ada","full_text":"first","tweeted_at":"2026-05-01T10:00:00.000Z",
       "extended_media":[{"media_url_https":"https://example.com/one.png","type":"photo"}],
       "tweet_url":"https://x.com/ada/status/1"},
      {"bookmark_date":"2026-05-02T12:00:00.000Z","profile_image_url_https":"https://example.com/b.png",
       "screen_name":"grace","name":"Grace","full_text":"second","tweeted_at":"2026-05-02T10:00:00.000Z",
       "extended_media":[{"media_url_https":"https://example.com/two.png","type":"photo"}],
       "tweet_url":"https://x.com/grace/status/2"},
      {"bookmark_date":"2026-05-03T12:00:00.000Z","profile_image_url_https":"https://example.com/c.png",
       "screen_name":"linus","name":"Linus","full_text":"third","tweeted_at":"2026-05-03T10:00:00.000Z",
       "extended_media":[{"media_url_https":"https://example.com/three.png","type":"photo"}],
       "tweet_url":"https://x.com/linus/status/3"}
    ]"#
}

#[test]
fn gallery_lists_analysed_media_in_hue_order() {
    use eterea_logic::palette::{MediaPalette, PaletteColor};

    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("gallery.json", gallery_json())
        .expect("json import should succeed");
    let pending = services
        .db
        .pending_media_palettes(10)
        .expect("palette queue should load");
    assert_eq!(pending.len(), 3, "each imported image queues one palette");

    // Nothing analysed yet: the wall is empty rather than showing unsorted tiles.
    let empty = services.gallery(Default::default()).expect("empty gallery");
    assert!(empty.tiles.is_empty());
    assert_eq!(empty.chromatic, 0);

    let palette = |hue: Option<f32>, lightness: f32| MediaPalette {
        hue,
        chroma: 30.0,
        lightness,
        colors: vec![PaletteColor {
            lab: [lightness, 20.0, 10.0],
            weight: 1.0,
        }],
    };
    services
        .db
        .store_media_palette(pending[0].media_id, &palette(Some(300.0), 40.0))
        .expect("store palette");
    services
        .db
        .store_media_palette(pending[1].media_id, &palette(Some(30.0), 60.0))
        .expect("store palette");
    services
        .db
        .store_media_palette(pending[2].media_id, &palette(None, 50.0))
        .expect("store palette");

    let wall = services.gallery(Default::default()).expect("gallery wall");
    assert_eq!(wall.tiles.len(), 3);
    assert_eq!(
        wall.chromatic, 2,
        "the mono tile starts the neutral section"
    );
    assert_eq!(wall.tiles[0].hue, Some(30.0));
    assert_eq!(wall.tiles[0].bookmark_id, pending[1].bookmark_id);
    assert!(
        wall.tiles[0].display_url.starts_with("https://"),
        "a tile carries the image URL the view will request"
    );
    assert!(!wall.tiles[0].handle.is_empty());
    assert!(wall.tiles[0].tweeted_at > 0);
    assert_eq!(wall.tiles[1].hue, Some(300.0));
    assert_eq!(wall.tiles[2].hue, None, "mono images sort last");

    // The lightness order reads the whole archive lightest first and has no
    // neutral section; the hue orders keep one.
    let light = services
        .gallery(crate::types::GalleryOrder::Lightness)
        .expect("lightness wall");
    assert_eq!(light.chromatic, 3);
    let lightness: Vec<f32> = light.tiles.iter().map(|tile| tile.lightness).collect();
    let mut sorted = lightness.clone();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    assert_eq!(lightness, sorted);
    let hue = services
        .gallery(crate::types::GalleryOrder::HueAscending)
        .expect("hue wall");
    assert_eq!(hue.chromatic, 2);
}

/// A delete must leave no derived view behind: the wall, the feed, the graph
/// and the calendar all read the archive they claim to, without a restart.
#[test]
fn deleting_a_post_removes_it_from_every_derived_view() {
    use eterea_logic::palette::{MediaPalette, PaletteColor};

    let services = AppServices::open_memory().expect("in-memory services should open");
    services
        .import_content("gallery.json", gallery_json())
        .expect("json import should succeed");
    let pending = services
        .db
        .pending_media_palettes(10)
        .expect("palette queue should load");
    let palette = MediaPalette {
        hue: Some(120.0),
        chroma: 30.0,
        lightness: 50.0,
        colors: vec![PaletteColor {
            lab: [50.0, 20.0, 10.0],
            weight: 1.0,
        }],
    };
    for row in &pending {
        services
            .db
            .store_media_palette(row.media_id, &palette)
            .expect("store palette");
    }
    // Two posts share a tag, so the graph has a weighted node to shrink.
    let first = pending[0].bookmark_id.clone();
    let second = pending[1].bookmark_id.clone();
    services
        .set_bookmark_tags(&first, &["rust".to_string()])
        .expect("tag first");
    services
        .set_bookmark_tags(&second, &["rust".to_string()])
        .expect("tag second");

    let graph_rust = |services: &AppServices| {
        let graph = services
            .graph_data(&crate::types::GraphRequest::new(800, 4_000))
            .expect("graph");
        graph
            .nodes
            .iter()
            .find(|node| node.tag == "rust")
            .map(|node| node.bookmark_count)
            .unwrap_or_default()
    };
    let calendar_count = |services: &AppServices| {
        let month = services
            .calendar_data(&crate::types::CalendarRequest::new("2026-05"))
            .expect("calendar");
        month.days.iter().map(|day| day.bookmark_count).sum::<i64>()
    };

    assert_eq!(
        services
            .gallery(Default::default())
            .expect("wall")
            .tiles
            .len(),
        3
    );
    assert_eq!(services.list_bookmarks(0, 10).expect("feed").total, 3);
    assert_eq!(graph_rust(&services), 2);
    assert_eq!(calendar_count(&services), 3);

    assert!(
        services.delete_bookmark(&first).expect("delete"),
        "the post was there to delete"
    );

    let wall = services
        .gallery(Default::default())
        .expect("wall after delete");
    assert_eq!(wall.tiles.len(), 2, "the wall drops the deleted image");
    assert!(
        wall.tiles.iter().all(|tile| tile.bookmark_id != first),
        "no tile points at the deleted post"
    );
    assert_eq!(services.list_bookmarks(0, 10).expect("feed").total, 2);
    assert_eq!(graph_rust(&services), 1, "the tag count drops");
    assert_eq!(calendar_count(&services), 2, "the calendar day count drops");
}

/// Timing probe for the wall read, run against a copy of a real archive:
/// `ETEREA_BENCH_DB=/path/to/bookmarks.db cargo test -p eterea-app --lib
/// bench_gallery_read -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_gallery_read() {
    let Ok(path) = std::env::var("ETEREA_BENCH_DB") else {
        return;
    };
    let services = AppServices::open(std::path::Path::new(&path)).expect("open archive");
    for _ in 0..3 {
        let started = std::time::Instant::now();
        let wall = services.gallery(Default::default()).expect("wall");
        eprintln!(
            "gallery read: {} tiles in {:.2} ms",
            wall.tiles.len(),
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}

/// Build a minimal stored-entry ZIP for import tests without adding a zip
/// dependency to this crate.
fn stored_zip(entries: &[(&str, &str)]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, content) in entries {
        let name_bytes = name.as_bytes();
        let data = content.as_bytes();
        let crc = crc32(data);
        let offset = out.len() as u32;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
