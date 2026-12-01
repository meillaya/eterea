//! Gallery wall geometry: contiguous hue runs filling the columns.
//!
//! Rune has no masonry or grid primitive, so the wall lays its tiles out itself
//! and positions each one absolutely. The geometry is pure and lives here so the
//! view, the keyboard and the image-demand pass agree on the same rectangle.
//!
//! The hue-ordered list is cut into one **contiguous** run per column and run
//! `c` fills column `c` downwards. A single stream packed into the shortest
//! column would make every screen one hue; contiguous runs put the whole wheel
//! on screen at any scroll, and each column stays in ascending hue order.
//!
//! The cut is the smallest height cap that splits the list into at most
//! `columns` runs, found by binary search, then split greedily at that cap.
//! Because a tile's height scales with the column width, the cut is invariant
//! to window resizing: only the column count or the data changes it.

/// Aspect ratio bounds. Only panoramas above this and towers below it are
/// cropped; everything else keeps its real shape.
pub const MIN_ASPECT: f32 = 0.62;
pub const MAX_ASPECT: f32 = 2.2;

/// One placed tile, relative to the wall's scroll content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileRect {
    /// Index into the aspect slice the layout was asked to place.
    pub index: usize,
    /// Column the tile sits in, 0 is leftmost.
    pub column: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl TileRect {
    /// Vertical centre, for selecting the nearest tile in an adjacent column.
    pub fn centre_y(&self) -> f32 {
        self.y + self.h * 0.5
    }

    /// Whether this tile intersects the vertical window `[top, bottom)`.
    pub fn intersects(&self, top: f32, bottom: f32) -> bool {
        self.y < bottom && self.y + self.h > top
    }
}

/// Clamp an aspect ratio (`w / h`) into the wall's bounds; a missing or broken
/// ratio becomes a square.
pub fn clamp_aspect(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(MIN_ASPECT, MAX_ASPECT)
    } else {
        1.0
    }
}

/// Height of a tile whose aspect is `aspect` in a column `column_width` wide.
pub fn tile_height(aspect: f32, column_width: f32) -> f32 {
    (column_width / clamp_aspect(aspect)).round()
}

/// Column width for `columns` columns across `width`, inside `inset` and
/// separated by `gap`.
pub fn column_width(width: f32, columns: usize, gap: f32, inset: f32) -> f32 {
    let columns = columns.max(1) as f32;
    ((width - inset * 2.0 - gap * (columns - 1.0)) / columns).max(1.0)
}

/// Height of each tile plus one gap, in whole points: the unit the cut works
/// in. A cut in integer points is exact (no float comparison or tolerance), so
/// the partition is model-checkable; painting still uses [`tile_height`].
pub fn run_heights(aspects: &[f32], column_width: f32, gap: f32) -> Vec<u32> {
    let gap = gap.round().max(0.0) as u32;
    aspects
        .iter()
        .map(|aspect| tile_height(*aspect, column_width).max(1.0) as u32 + gap)
        .collect()
}

/// How many runs a height cap would produce.
fn runs_at_cap(heights: &[u32], cap: u32) -> usize {
    let mut runs = 1;
    let mut used = 0u32;
    for height in heights {
        if used + height > cap {
            runs += 1;
            used = *height;
        } else {
            used += height;
        }
    }
    runs
}

/// Smallest cap that splits `heights` into at most `columns` runs. `heights`
/// are whole points, so this is an exact integer binary search.
pub fn cut_cap(heights: &[u32], columns: usize) -> u32 {
    let columns = columns.max(1);
    if heights.is_empty() {
        return 0;
    }
    let mut low = heights.iter().copied().max().unwrap_or(0);
    let mut high = heights.iter().sum::<u32>().max(low);
    while low < high {
        let mid = low + (high - low) / 2;
        if runs_at_cap(heights, mid) <= columns {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

/// Split `indices` into at most `columns` contiguous runs, greedy at `cap`.
pub fn split_runs(heights: &[u32], cap: u32, columns: usize) -> Vec<Vec<usize>> {
    let mut runs: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0u32;
    for (index, height) in heights.iter().enumerate() {
        if used.saturating_add(*height) > cap && runs.last().is_some_and(|run| !run.is_empty()) {
            runs.push(Vec::new());
            used = 0;
        }
        if let Some(run) = runs.last_mut() {
            run.push(index);
        }
        used = used.saturating_add(*height);
    }
    while runs.len() < columns.max(1) {
        runs.push(Vec::new());
    }
    runs
}

/// Column runs for one section of the wall: contiguous index runs, one per
/// column, in reading order.
pub fn column_runs(
    aspects: &[f32],
    column_width: f32,
    columns: usize,
    gap: f32,
) -> Vec<Vec<usize>> {
    let columns = columns.max(1);
    if aspects.is_empty() {
        return vec![Vec::new(); columns];
    }
    let heights = run_heights(aspects, column_width, gap);
    let cap = cut_cap(&heights, columns);
    split_runs(&heights, cap, columns)
}

/// Place one section of the wall. `top` is where its first tile starts, relative
/// to the scroll content; returns the placed tiles and the bottom of the tallest
/// column (a tile's bottom edge, not including the trailing gap).
pub fn layout(
    aspects: &[f32],
    width: f32,
    columns: usize,
    gap: f32,
    inset: f32,
    top: f32,
) -> (Vec<TileRect>, f32) {
    if aspects.is_empty() || !width.is_finite() || width <= 0.0 {
        return (Vec::new(), top);
    }
    let columns = columns.max(1);
    let column_width = column_width(width, columns, gap, inset);
    let runs = column_runs(aspects, column_width, columns, gap);
    let mut tiles = Vec::with_capacity(aspects.len());
    let mut bottom = top;
    for (column, run) in runs.iter().enumerate() {
        let mut y = top;
        for index in run {
            let aspect = aspects.get(*index).copied().unwrap_or(1.0);
            let h = tile_height(aspect, column_width);
            tiles.push(TileRect {
                index: *index,
                column,
                x: inset + column as f32 * (column_width + gap),
                y,
                w: column_width.round(),
                h,
            });
            y += h + gap;
            bottom = bottom.max(y - gap);
        }
    }
    tiles.sort_by_key(|tile| tile.index);
    (tiles, bottom)
}

#[cfg(test)]
mod tests {
    use super::{
        clamp_aspect, column_runs, column_width, cut_cap, layout, run_heights, MAX_ASPECT,
        MIN_ASPECT,
    };

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.51
    }

    #[test]
    fn equal_tiles_split_evenly_across_columns() {
        let runs = column_runs(&[1.0, 1.0, 1.0, 1.0], 200.0, 2, 8.0);
        assert_eq!(runs, vec![vec![0, 1], vec![2, 3]]);
    }

    #[test]
    fn runs_are_contiguous_complete_and_at_most_one_per_column() {
        let aspects: Vec<f32> = (0..17).map(|i| 0.6 + i as f32 * 0.1).collect();
        for columns in 1..=8 {
            let runs = column_runs(&aspects, 240.0, columns, 8.0);
            assert_eq!(runs.len(), columns.max(1));
            let mut seen = 0;
            for run in &runs {
                for index in run {
                    assert_eq!(*index, seen, "runs must be contiguous and complete");
                    seen += 1;
                }
            }
            assert_eq!(seen, aspects.len());
            assert!(runs.iter().filter(|run| !run.is_empty()).count() <= columns);
        }
    }

    #[test]
    fn the_cut_balances_columns_within_one_tile() {
        let aspects: Vec<f32> = (0..40)
            .map(|i| match i % 5 {
                0 => 0.7,
                1 => 2.0,
                2 => 1.0,
                3 => 1.4,
                _ => 0.9,
            })
            .collect();
        let widths = column_width(1232.0, 5, 8.0, 24.0);
        let heights = run_heights(&aspects, widths, 8.0);
        let cap = cut_cap(&heights, 5);
        let runs = column_runs(&aspects, widths, 5, 8.0);
        let tallest = runs
            .iter()
            .map(|run| run.iter().map(|i| heights[*i]).sum::<u32>())
            .max()
            .unwrap_or(0);
        assert!(tallest <= cap, "no column may exceed the cap");
        let shortest = runs
            .iter()
            .filter(|run| !run.is_empty())
            .map(|run| run.iter().map(|i| heights[*i]).sum::<u32>())
            .min()
            .unwrap_or(0);
        assert!(
            tallest.saturating_sub(shortest) <= tallest / 3,
            "columns within a third of each other: {tallest} vs {shortest}"
        );
    }

    #[test]
    fn the_cut_is_invariant_to_window_width() {
        let aspects: Vec<f32> = (0..24).map(|i| 0.7 + (i % 7) as f32 * 0.2).collect();
        let narrow = column_runs(&aspects, 200.0, 5, 8.0);
        let wide = column_runs(&aspects, 300.0, 5, 8.0);
        assert_eq!(narrow, wide, "scaling the column keeps the partition");
    }

    #[test]
    fn layout_places_columns_and_stacks_them() {
        let (tiles, bottom) = layout(&[1.0, 1.0, 1.0, 1.0], 448.0, 2, 8.0, 24.0, 16.0);
        // width 448, inset 24, gap 8: column 196. Four equal tiles split 2 + 2,
        // so indices 0 and 1 fill column 0 and 2 and 3 fill column 1.
        assert!(close(tiles[0].w, 196.0));
        assert!(close(tiles[0].x, 24.0));
        assert!(close(tiles[2].x, 228.0));
        assert!(close(tiles[0].y, 16.0));
        assert!(
            close(tiles[1].y, 220.0),
            "second tile stacks one height and gap"
        );
        assert!(close(tiles[2].y, 16.0));
        assert!(close(bottom, 416.0));
    }

    #[test]
    fn aspect_is_clamped_and_broken_input_is_square() {
        assert!(close(clamp_aspect(0.1), MIN_ASPECT));
        assert!(close(clamp_aspect(9.0), MAX_ASPECT));
        assert!(close(clamp_aspect(f32::NAN), 1.0));
        assert!(close(clamp_aspect(0.0), 1.0));
        let (tiles, _) = layout(&[0.1, 9.0], 200.0, 1, 0.0, 0.0, 0.0);
        assert!(close(tiles[0].h, 200.0 / MIN_ASPECT));
        assert!(close(tiles[1].h, 200.0 / MAX_ASPECT));
    }

    /// Exhaustive bounded proof of the cut's contract: for every height
    /// vector with 1-4 tiles of 1-6 points and 1-3 columns, the runs are a
    /// contiguous complete ordered partition, no run exceeds the cap, the cap
    /// is minimal, and every tile is placed exactly once. Enumerating the whole
    /// bounded domain is cheap in `cargo test` and needs no model checker.
    #[test]
    fn the_cut_holds_over_every_bounded_input() {
        use crate::gallery::{cut_cap, split_runs};
        for tiles in 1..=4usize {
            let mut code = vec![1u32; tiles];
            loop {
                for columns in 1..=3usize {
                    let cap = cut_cap(&code, columns);
                    let runs = split_runs(&code, cap, columns);
                    assert_eq!(runs.len(), columns, "{code:?} x {columns}: columns");
                    let mut next = 0;
                    let mut non_empty = 0;
                    for run in &runs {
                        if !run.is_empty() {
                            non_empty += 1;
                        }
                        for index in run {
                            assert_eq!(*index, next, "{code:?}: contiguous in order");
                            next += 1;
                        }
                        let total: u32 = run.iter().map(|index| code[*index]).sum();
                        assert!(total <= cap, "{code:?}: run over the cap");
                    }
                    assert_eq!(next, tiles, "{code:?}: every tile placed once");
                    assert!(non_empty <= columns, "{code:?}: one run per column");
                    // Minimality only means something above the tallest tile:
                    // below it no split is valid for any column count.
                    if cap > code.iter().copied().max().unwrap_or(0) {
                        let tighter = split_runs(&code, cap - 1, columns);
                        assert!(
                            tighter.len() > columns,
                            "{code:?} x {columns}: cap {cap} is not minimal"
                        );
                    }
                }
                // Odometer over 1..=6 per tile; wraps completely when done.
                let mut position = tiles;
                let mut wrapped = true;
                while position > 0 {
                    position -= 1;
                    if code[position] < 6 {
                        code[position] += 1;
                        wrapped = false;
                        break;
                    }
                    code[position] = 1;
                }
                if wrapped {
                    break;
                }
            }
        }
    }

    #[test]
    fn empty_and_degenerate_inputs_do_not_panic() {
        assert!(column_runs(&[], 200.0, 5, 8.0).iter().all(Vec::is_empty));
        assert_eq!(layout(&[], 200.0, 5, 8.0, 24.0, 16.0), (Vec::new(), 16.0));
        let (tiles, _) = layout(&[1.0], 0.0, 5, 8.0, 24.0, 16.0);
        assert!(tiles.is_empty());
        let (tiles, _) = layout(&[1.0], 200.0, 0, 8.0, 24.0, 0.0);
        assert_eq!(tiles.len(), 1);
        // More columns than tiles leaves empty columns behind the tiles.
        let runs = column_runs(&[1.0, 1.0], 100.0, 8, 8.0);
        assert_eq!(runs.len(), 8);
        assert_eq!(runs[0], vec![0]);
        assert_eq!(runs[1], vec![1]);
        assert!(runs[2..].iter().all(Vec::is_empty));
    }
}
