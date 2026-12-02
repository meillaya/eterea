use super::AppServices;
use crate::types::BookmarkQuery;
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
