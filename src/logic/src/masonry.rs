//! Masonry geometry for the colour gallery.
//!
//! Rune has no masonry or grid primitive, so the gallery lays tiles out itself
//! and positions each one absolutely. The geometry is pure and lives here so the
//! view and the image-demand pass agree on exactly the same rectangle, and so the
//! placement rules are unit-testable without a window.
//!
//! Tiles keep their reading order: each one goes to whichever column currently
//! ends highest, so the hue sequence reads left to right down the page instead of
//! being split into fixed per-column ranges.

/// Aspect ratio bounds. A panorama would otherwise be a sliver and a tall
/// screenshot a full column; both are clamped so the grid keeps its rhythm.
pub const MIN_ASPECT: f32 = 0.6;
pub const MAX_ASPECT: f32 = 1.8;

/// One placed tile: `[x, y, w, h]` in points, relative to the grid origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MasonryRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl MasonryRect {
    /// Whether this tile intersects the vertical window `[top, bottom)`.
    pub fn intersects(&self, top: f32, bottom: f32) -> bool {
        self.y < bottom && self.y + self.h > top
    }
}

/// Column count for a viewport: one column per `target` points of width, at
/// least one, at most `max`. A narrow window falls back to two columns rather
/// than a single strip of poster-sized tiles.
pub fn columns_for(width: f32, target: f32, max: usize) -> usize {
    if !width.is_finite() || width <= 0.0 || target <= 0.0 {
        return 1;
    }
    let count = (width / target).round().max(2.0) as usize;
    count.clamp(1, max.max(1))
}

/// Place tiles of the given aspect ratios (`w / h`) into `columns` columns.
///
/// Returns one rectangle per aspect in the same order, plus the total height.
/// The grid is `width` wide with `gap` between columns and between rows; the
/// total height includes the trailing gap so the caller can add its own padding.
pub fn layout(aspects: &[f32], width: f32, columns: usize, gap: f32) -> (Vec<MasonryRect>, f32) {
    let columns = columns.max(1);
    if !width.is_finite() || width <= 0.0 || aspects.is_empty() {
        return (Vec::new(), 0.0);
    }
    let gap = if gap.is_finite() && gap >= 0.0 {
        gap
    } else {
        0.0
    };
    let column_width = ((width - gap * (columns - 1) as f32) / columns as f32).max(1.0);
    let mut heights = vec![0.0f32; columns];
    let mut rects = Vec::with_capacity(aspects.len());
    for aspect in aspects {
        // Shorter columns fill first; ties go left so the reading order is stable.
        let column = heights
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| {
                left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(index, _)| index)
            .unwrap_or(0);
        let clamped = if aspect.is_finite() && *aspect > 0.0 {
            aspect.clamp(MIN_ASPECT, MAX_ASPECT)
        } else {
            1.0
        };
        let height = (column_width / clamped).round();
        rects.push(MasonryRect {
            x: column as f32 * (column_width + gap),
            y: heights[column],
            w: column_width.round(),
            h: height,
        });
        heights[column] += height + gap;
    }
    let total = heights.iter().copied().fold(0.0f32, f32::max).max(0.0) - gap;
    (rects, total.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::{columns_for, layout, MasonryRect};

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.5
    }

    #[test]
    fn places_each_tile_in_the_shortest_column() {
        let (rects, total) = layout(&[1.0, 1.0, 1.0, 1.0], 400.0, 2, 0.0);
        assert_eq!(rects.len(), 4);
        // Two columns of 200: tile 0 and 1 top row, 2 and 3 below them.
        assert!(close(rects[0].x, 0.0) && close(rects[0].y, 0.0));
        assert!(close(rects[1].x, 200.0) && close(rects[1].y, 0.0));
        assert!(close(rects[2].x, 0.0) && close(rects[2].y, 200.0));
        assert!(close(rects[3].x, 200.0) && close(rects[3].y, 200.0));
        assert!(close(total, 400.0));
    }

    #[test]
    fn aspect_controls_height_and_is_clamped() {
        // One 300pt column: height is width / aspect.
        let (rects, _) = layout(&[1.5, 0.1, 9.0], 300.0, 1, 0.0);
        assert!(close(rects[0].h, 200.0), "wide tile is short");
        // 0.1 clamps to MIN_ASPECT and 9.0 to MAX_ASPECT.
        assert!(close(rects[1].h, 300.0 / super::MIN_ASPECT));
        assert!(close(rects[2].h, 300.0 / super::MAX_ASPECT));
        // Three tiles stacked, one per row.
        assert!(close(rects[1].y, 200.0));
    }

    #[test]
    fn gap_separates_columns_and_rows() {
        let (rects, total) = layout(&[1.0, 1.0], 210.0, 2, 10.0);
        // (210 - 10) / 2 = 100 wide, offset by 110 for the second column.
        assert!(close(rects[0].w, 100.0));
        assert!(close(rects[1].x, 110.0));
        assert!(close(total, 100.0));
    }

    #[test]
    fn invalid_inputs_do_not_panic() {
        assert_eq!(layout(&[], 100.0, 2, 8.0), (Vec::new(), 0.0));
        assert_eq!(layout(&[1.0], 0.0, 2, 8.0).0.len(), 0);
        assert_eq!(layout(&[1.0], 100.0, 0, 8.0).0.len(), 1);
        let (rects, _) = layout(&[f32::NAN, f32::INFINITY], 100.0, 1, 0.0);
        assert_eq!(rects.len(), 2);
        assert!(rects.iter().all(|rect| rect.h > 0.0));
    }

    #[test]
    fn intersects_selects_the_visible_window() {
        let rect = MasonryRect {
            x: 0.0,
            y: 100.0,
            w: 50.0,
            h: 100.0,
        };
        assert!(rect.intersects(0.0, 150.0));
        assert!(rect.intersects(150.0, 300.0));
        assert!(!rect.intersects(200.0, 300.0));
        assert!(!rect.intersects(0.0, 100.0));
    }

    #[test]
    fn columns_follow_width_and_stay_bounded() {
        assert_eq!(columns_for(0.0, 280.0, 6), 1);
        assert_eq!(columns_for(300.0, 280.0, 6), 2);
        assert_eq!(columns_for(1200.0, 280.0, 6), 4);
        assert_eq!(columns_for(4000.0, 280.0, 6), 6);
    }
}
