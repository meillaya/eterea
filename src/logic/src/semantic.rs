//! Pure vector helpers for the optional semantic index.
//!
//! The index itself lives in SQLite and the model runs outside this crate; what
//! is pure is the arithmetic: normalising a query, comparing two vectors, and
//! fusing a keyword ranking with a vector ranking. Keeping it here lets the
//! verification harnesses model it without a database or a model.

use std::collections::BTreeMap;

/// L2-normalise a vector in place.
///
/// Returns false for an empty vector, a zero vector or one with a non-finite
/// component, so a broken model output cannot poison the index.
pub fn normalize(vector: &mut [f32]) -> bool {
    if vector.is_empty() || vector.iter().any(|value| !value.is_finite()) {
        return false;
    }
    let squared = vector
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>();
    let norm = squared.sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return false;
    }
    let norm = norm as f32;
    for value in vector.iter_mut() {
        *value /= norm;
    }
    true
}

/// Dot product of two same-length vectors.
///
/// For L2-normalised vectors this is their cosine similarity. A length mismatch
/// or a non-finite component returns None rather than a number from a different
/// embedding space.
pub fn dot(left: &[f32], right: &[f32]) -> Option<f32> {
    if left.len() != right.len() || left.is_empty() {
        return None;
    }
    let mut total = 0.0f64;
    for (a, b) in left.iter().zip(right) {
        if !a.is_finite() || !b.is_finite() {
            return None;
        }
        total += f64::from(*a) * f64::from(*b);
    }
    Some(total as f32)
}

/// Rank rows of a row-major matrix against a query vector.
///
/// Returns `(row_index, score)` pairs, best first, with ties broken by row
/// index. A row with the wrong dimension or a non-finite score is skipped
/// instead of poisoning the ranking.
pub fn rank_rows(rows: &[f32], dim: usize, query: &[f32], limit: usize) -> Vec<(usize, f32)> {
    if dim == 0 || query.len() != dim || limit == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(usize, f32)> = rows
        .chunks_exact(dim)
        .enumerate()
        .filter_map(|(index, row)| dot(query, row).map(|score| (index, score)))
        .collect();
    scored.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    scored.truncate(limit);
    scored
}

/// Fuse two ranked id lists with reciprocal rank fusion.
///
/// The score for an id is `1 / (rank_constant + rank)` summed over the lists it
/// appears in, with ranks starting at 1. Ties break on the id so the ordering is
/// deterministic, and the result is truncated to `limit`.
pub fn reciprocal_rank_fusion(
    keyword: &[String],
    semantic: &[String],
    rank_constant: usize,
    limit: usize,
) -> Vec<(String, f32)> {
    reciprocal_rank_fusion_weighted(keyword, semantic, rank_constant, 1.0, 1.0, limit)
}

/// Reciprocal rank fusion with a weight per side.
///
/// The semantic side is weighted above the keyword side in the app because a
/// relaxed keyword query can match two common words and outrank a good vector
/// neighbour; the keyword score remains a tie-breaker for exact matches.
pub fn reciprocal_rank_fusion_weighted(
    keyword: &[String],
    semantic: &[String],
    rank_constant: usize,
    keyword_weight: f32,
    semantic_weight: f32,
    limit: usize,
) -> Vec<(String, f32)> {
    reciprocal_rank_fusion_many(
        &[(keyword, keyword_weight), (semantic, semantic_weight)],
        rank_constant,
        limit,
    )
}

/// Reciprocal rank fusion over any number of weighted rankings.
///
/// Each list contributes `weight / (rank_constant + rank)` to an id's score,
/// with ranks starting at 1. A zero-weight list still counts for nothing; ids
/// that appear in several lists add up, so agreement wins. Ties break on the
/// id, and the result is truncated to `limit`.
pub fn reciprocal_rank_fusion_many(
    lists: &[(&[String], f32)],
    rank_constant: usize,
    limit: usize,
) -> Vec<(String, f32)> {
    if limit == 0 {
        return Vec::new();
    }
    let rank_constant = rank_constant.max(1);
    let mut scores: BTreeMap<&str, f32> = BTreeMap::new();
    for (ids, weight) in lists {
        if *weight == 0.0 {
            continue;
        }
        for (rank, id) in ids.iter().enumerate() {
            *scores.entry(id.as_str()).or_insert(0.0) +=
                *weight / (rank_constant + rank + 1) as f32;
        }
    }
    let mut ranked: Vec<(String, f32)> = scores
        .into_iter()
        .map(|(id, score)| (id.to_string(), score))
        .collect();
    ranked.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    ranked.truncate(limit);
    ranked
}

#[cfg(test)]
mod tests {
    use super::{
        dot, normalize, rank_rows, reciprocal_rank_fusion, reciprocal_rank_fusion_weighted,
    };

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn normalize_makes_a_unit_vector_and_rejects_broken_input() {
        let mut vector = vec![3.0, 4.0];
        assert!(normalize(&mut vector));
        let length = vector.iter().map(|value| value * value).sum::<f32>();
        assert!((length - 1.0).abs() < 1e-6, "length squared {length}");
        assert!((vector[0] - 0.6).abs() < 1e-6);

        let mut zero = vec![0.0, 0.0];
        assert!(!normalize(&mut zero));
        let mut empty: Vec<f32> = Vec::new();
        assert!(!normalize(&mut empty));
        let mut broken = vec![1.0, f32::NAN];
        assert!(!normalize(&mut broken));
    }

    #[test]
    fn dot_requires_matching_finite_vectors() {
        assert_eq!(dot(&[1.0, 0.0], &[1.0, 0.0]), Some(1.0));
        assert_eq!(dot(&[1.0, 0.0], &[0.0, 1.0]), Some(0.0));
        assert_eq!(dot(&[1.0], &[1.0, 2.0]), None);
        assert_eq!(dot(&[1.0, f32::INFINITY], &[1.0, 0.0]), None);
        assert_eq!(dot(&[], &[]), None);
    }

    #[test]
    fn rank_rows_skips_bad_rows_and_orders_by_score() {
        let rows = vec![0.0, 1.0, 1.0, 0.0, f32::NAN, 1.0];
        let ranked = rank_rows(&rows, 2, &[1.0, 0.0], 5);
        assert_eq!(ranked, vec![(1, 1.0), (0, 0.0)]);
        assert!(rank_rows(&rows, 2, &[1.0], 5).is_empty());
        assert!(rank_rows(&rows, 0, &[1.0], 5).is_empty());
        assert!(rank_rows(&rows, 2, &[1.0, 0.0], 0).is_empty());
    }

    #[test]
    fn fusion_ranks_agreement_first_and_breaks_ties_by_id() {
        let keyword = ids(&["a", "b"]);
        let semantic = ids(&["b", "c"]);
        let fused = reciprocal_rank_fusion(&keyword, &semantic, 60, 10);
        assert_eq!(fused[0].0, "b", "an id in both lists ranks first");
        assert_eq!(fused.len(), 3);
        let order: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(order, vec!["b", "a", "c"]);

        let limited = reciprocal_rank_fusion(&keyword, &semantic, 60, 2);
        assert_eq!(limited.len(), 2);

        // Weighting the semantic side lifts its first result over the keyword
        // side's first result when they are otherwise tied.
        let weighted = reciprocal_rank_fusion_weighted(&ids(&["a"]), &ids(&["b"]), 60, 1.0, 2.0, 2);
        assert_eq!(weighted[0].0, "b");
        assert!(weighted[0].1 > weighted[1].1);
    }

    #[test]
    fn three_way_fusion_rewards_agreement_and_respects_weights() {
        use super::reciprocal_rank_fusion_many;

        let keyword = ids(&["k1", "shared"]);
        let text = ids(&["t1", "shared"]);
        let image = ids(&["shared", "i1"]);
        let fused =
            reciprocal_rank_fusion_many(&[(&keyword, 1.0), (&text, 2.0), (&image, 1.0)], 60, 10);
        assert_eq!(fused[0].0, "shared", "an id in all three lists wins");
        let order: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        // t1 outranks k1 and i1 because the text list is weighted double.
        assert_eq!(order, vec!["shared", "t1", "k1", "i1"]);

        // A zero weight contributes nothing.
        let unweighted = reciprocal_rank_fusion_many(&[(&keyword, 1.0), (&text, 0.0)], 60, 10);
        assert!(!unweighted.iter().any(|(id, _)| id == "t1"));
        assert!(reciprocal_rank_fusion_many(&[(&keyword, 1.0)], 60, 0).is_empty());
    }

    #[test]
    fn fusion_handles_one_sided_and_empty_lists() {
        let fused = reciprocal_rank_fusion(&ids(&["x"]), &[], 60, 10);
        assert_eq!(fused, vec![("x".to_string(), 1.0 / 61.0)]);
        assert!(reciprocal_rank_fusion(&[], &[], 60, 10).is_empty());
        assert!(reciprocal_rank_fusion(&ids(&["x"]), &ids(&["x"]), 60, 0).is_empty());
    }
}
