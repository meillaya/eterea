//! Pure fusion and paging for the hybrid feed.
//!
//! Kept outside the `semantic` feature gate so the ranking and total contract
//! can be tested without the ONNX embedder.

use eterea_core::{BookmarkQuery, IMAGE_WEIGHT, RRF_RANK_CONSTANT, SEMANTIC_WEIGHT};
use eterea_logic::semantic::reciprocal_rank_fusion_many;

/// Fuse the three bounded candidate lists over their full union, then slice
/// the requested page. `total` is the size of that fused union, independent of
/// the requested `limit`/`offset`, so paging past the first page works and the
/// reported count does not change with the page size.
#[cfg_attr(not(feature = "semantic"), allow(dead_code))]
pub(super) fn fuse_page(
    keyword: &[String],
    semantic: &[String],
    images: &[String],
    query: &BookmarkQuery,
) -> (i64, Vec<String>) {
    let candidate_union = keyword
        .len()
        .saturating_add(semantic.len())
        .saturating_add(images.len());
    let fused = reciprocal_rank_fusion_many(
        &[
            (keyword, 1.0),
            (semantic, SEMANTIC_WEIGHT),
            (images, IMAGE_WEIGHT),
        ],
        RRF_RANK_CONSTANT,
        candidate_union,
    );
    let total = fused.len() as i64;
    let page_ids = fused
        .into_iter()
        .skip(query.offset)
        .take(query.limit)
        .map(|(id, _)| id)
        .collect();
    (total, page_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_total_is_independent_of_the_requested_page_window() {
        let ids = |values: &[&str]| -> Vec<String> {
            values.iter().map(|value| value.to_string()).collect()
        };
        let keyword = ids(&["a", "b", "c", "d"]);
        let semantic = ids(&["c", "d", "e", "f"]);
        let images = ids(&["f", "g"]);
        // The union is a,b,c,d,e,f,g: seven distinct ids.
        let page = |offset: usize, limit: usize| {
            fuse_page(
                &keyword,
                &semantic,
                &images,
                &BookmarkQuery {
                    query: Some("anything".to_string()),
                    offset,
                    limit,
                    ..BookmarkQuery::default()
                },
            )
        };

        let (total, first) = page(0, 2);
        assert_eq!(total, 7, "total counts the fused candidate union");
        assert_eq!(first.len(), 2);

        let (second_total, second) = page(2, 2);
        assert_eq!(second_total, total, "total must not change with the page");
        assert_eq!(second.len(), 2);
        assert_ne!(first, second, "a later page contains different results");

        let (tiny_total, tiny) = page(0, 1);
        assert_eq!(tiny_total, total, "total is independent of limit");
        assert_eq!(tiny.len(), 1);

        let (past_total, past) = page(10, 5);
        assert_eq!(past_total, total, "total is independent of offset");
        assert!(past.is_empty(), "a page past the union is empty");

        let (full_total, mut all) = page(0, 100);
        assert_eq!(full_total, total);
        assert_eq!(all.len(), 7);
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 7, "the full page has no duplicate ids");
    }
}
