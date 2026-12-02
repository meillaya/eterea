//! Gallery wall geometry: one hue-ordered stream packed into columns.
//!
//! Rune has no masonry or grid primitive, so the wall lays its tiles out itself
//! and positions each one absolutely. The geometry is pure and lives here so the
//! view, the keyboard, the image-demand pass and the hue scrubber agree on the
//! same rectangle.
//!
//! The whole wall is one stream in hue order: each tile joins whichever column
//! currently ends highest, so a screen holds tiles with adjacent hues and
//! scrolling walks the spectrum. Columns are not separate hue bands; that was
//! tried and made every screen a quilt of five far-apart colours, which is
//! exactly what makes the hue impossible to feel while scrolling.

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

/// Height of a tile whose aspect is `aspect` in a column `column_width` wide,
/// in whole points.
pub fn tile_height(aspect: f32, column_width: f32) -> f32 {
    (column_width / clamp_aspect(aspect)).round().max(1.0)
}

/// Column width for `columns` columns across `width`, inside `inset` and
/// separated by `gap`.
pub fn column_width(width: f32, columns: usize, gap: f32, inset: f32) -> f32 {
    let columns = columns.max(1) as f32;
    ((width - inset * 2.0 - gap * (columns - 1.0)) / columns).max(1.0)
}

/// Place one hue-ordered stream into `columns` columns, shortest column first.
///
/// Returns one rectangle per aspect in input order, plus the wall's height
/// (a tile's bottom edge, without the trailing gap). Ties go to the leftmost
/// column so the reading order stays stable.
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
    let widths = column_width.round();
    let mut heights = vec![top; columns];
    let mut tiles = Vec::with_capacity(aspects.len());
    for (index, aspect) in aspects.iter().enumerate() {
        // The shortest column fills first; ties go left so order is stable.
        let column = heights
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| {
                left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(column, _)| column)
            .unwrap_or(0);
        let height = tile_height(*aspect, column_width);
        tiles.push(TileRect {
            index,
            column,
            x: inset + column as f32 * (column_width + gap),
            y: heights[column],
            w: widths,
            h: height,
        });
        heights[column] += height + gap;
    }
    let bottom = heights.iter().copied().fold(top, f32::max) - gap;
    (tiles, bottom.max(top))
}

/// The thumbnail rendition of an image URL for the wall.
///
/// A wall tile is at most a few hundred points wide, but the post's own URL is
/// the full-size original: fetching that for every tile is the wall's largest
/// cost. On X's image host the rendition is a `name` query parameter, so the
/// wall asks for the small one and the lightbox keeps the full-size URL. Any
/// other host, or a URL that already names a size, is returned unchanged:
/// eterea never invents a query parameter a host did not document.
pub fn small_media_url(url: &str) -> String {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://pbs.twimg.com/") {
        return trimmed.to_string();
    }
    let (path, query) = match trimmed.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (trimmed, None),
    };
    let mut params: Vec<(String, String)> = query
        .map(|query| {
            query
                .split('&')
                .filter(|part| !part.is_empty())
                .map(|part| match part.split_once('=') {
                    Some((key, value)) => (key.to_string(), value.to_string()),
                    None => (part.to_string(), String::new()),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut named = false;
    for (key, value) in &mut params {
        if key == "name" {
            *value = "small".to_string();
            named = true;
        }
    }
    if !named {
        params.push(("name".to_string(), "small".to_string()));
    }
    let query: Vec<String> = params
        .into_iter()
        .map(|(key, value)| {
            if value.is_empty() {
                key
            } else {
                format!("{key}={value}")
            }
        })
        .collect();
    format!("{path}?{}", query.join("&"))
}

/// The hue at a scroll position, for the scrubber's readout: the hue of the
/// tile whose top is closest to `y`. Tiles are in hue order, so this is the
/// hue the reader is looking at. `None` means the visible tile is neutral.
pub fn hue_at(rects: &[TileRect], hues: &[Option<f32>], y: f32) -> Option<Option<f32>> {
    let mut best: Option<(f32, Option<f32>)> = None;
    for rect in rects {
        let distance = (rect.y - y).abs();
        if best.is_none_or(|(closest, _)| distance < closest) {
            best = Some((distance, hues.get(rect.index).copied().flatten()));
        }
    }
    best.map(|(_, hue)| hue)
}

#[cfg(test)]
mod tests {
    use super::{clamp_aspect, column_width, hue_at, layout, tile_height, MAX_ASPECT, MIN_ASPECT};

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.51
    }

    #[test]
    fn equal_tiles_fill_the_columns_in_rows() {
        // Width 448, inset 24, gap 8: two 196 pt columns.
        let (tiles, bottom) = layout(&[1.0, 1.0, 1.0, 1.0], 448.0, 2, 8.0, 24.0, 16.0);
        assert_eq!(tiles.len(), 4);
        assert!(close(tiles[0].x, 24.0) && close(tiles[0].y, 16.0));
        assert!(close(tiles[1].x, 228.0) && close(tiles[1].y, 16.0));
        assert!(close(tiles[2].x, 24.0) && close(tiles[2].y, 220.0));
        assert!(close(tiles[3].x, 228.0) && close(tiles[3].y, 220.0));
        assert!(close(bottom, 416.0));
    }

    #[test]
    fn a_stream_places_every_tile_once_inside_the_wall() {
        let aspects: Vec<f32> = (0..40).map(|i| 0.7 + (i % 7) as f32 * 0.2).collect();
        for columns in 1..=8usize {
            let (tiles, bottom) = layout(&aspects, 1232.0, columns, 8.0, 24.0, 16.0);
            assert_eq!(tiles.len(), aspects.len());
            let mut seen = vec![false; aspects.len()];
            for (position, tile) in tiles.iter().enumerate() {
                assert_eq!(tile.index, position, "input order is kept");
                assert!(!seen[tile.index], "a tile is placed once");
                seen[tile.index] = true;
                assert!(tile.column < columns, "a column in range");
                assert!(tile.x >= 24.0, "inside the left inset");
                assert!(tile.y >= 16.0, "below the top");
                assert!(tile.h > 0.0 && tile.w > 0.0);
                assert!(tile.y + tile.h <= bottom + 0.5, "inside the wall height");
            }
            assert!(seen.iter().all(|seen| *seen));
        }
    }

    #[test]
    fn tiles_in_a_column_do_not_overlap() {
        let aspects: Vec<f32> = (0..30).map(|i| 0.6 + (i % 5) as f32 * 0.3).collect();
        let (tiles, _) = layout(&aspects, 960.0, 4, 8.0, 24.0, 0.0);
        let mut columns: Vec<Vec<&super::TileRect>> = vec![Vec::new(); 4];
        for tile in &tiles {
            columns[tile.column].push(tile);
        }
        for column in &mut columns {
            column.sort_by(|left, right| left.y.partial_cmp(&right.y).unwrap());
            for pair in column.windows(2) {
                assert!(
                    pair[1].y >= pair[0].y + pair[0].h,
                    "tiles in one column must stack, not overlap"
                );
            }
        }
    }

    #[test]
    fn the_wall_height_scales_with_the_stream() {
        let aspects = vec![1.0f32; 12];
        let (_, one) = layout(&aspects, 400.0, 1, 8.0, 24.0, 0.0);
        let (_, four) = layout(&aspects, 400.0, 4, 8.0, 24.0, 0.0);
        assert!(one > four, "more columns make a shorter wall");
        assert!(four > 0.0);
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

    #[test]
    fn empty_and_degenerate_inputs_do_not_panic() {
        assert!(layout(&[], 200.0, 5, 8.0, 24.0, 16.0).0.is_empty());
        assert_eq!(layout(&[], 200.0, 5, 8.0, 24.0, 16.0), (Vec::new(), 16.0));
        let (tiles, _) = layout(&[1.0], 0.0, 5, 8.0, 24.0, 16.0);
        assert!(tiles.is_empty());
        let (tiles, _) = layout(&[1.0], 200.0, 0, 8.0, 24.0, 0.0);
        assert_eq!(tiles.len(), 1);
        let (tiles, _) = layout(&[f32::NAN, f32::INFINITY], 200.0, 2, 8.0, 24.0, 0.0);
        assert_eq!(tiles.len(), 2);
        assert!(tiles.iter().all(|tile| tile.h > 0.0));
    }

    #[test]
    fn wall_tiles_ask_for_the_small_rendition() {
        use super::small_media_url;
        assert_eq!(
            small_media_url("https://pbs.twimg.com/media/abc.jpg?format=jpg&name=large"),
            "https://pbs.twimg.com/media/abc.jpg?format=jpg&name=small"
        );
        assert_eq!(
            small_media_url("https://pbs.twimg.com/media/abc.jpg"),
            "https://pbs.twimg.com/media/abc.jpg?name=small"
        );
        // A host that does not document the parameter is left alone.
        assert_eq!(
            small_media_url("https://example.com/photo.jpg"),
            "https://example.com/photo.jpg"
        );
        assert_eq!(small_media_url("  https://x.com/a  "), "https://x.com/a");
    }

    #[test]
    fn the_scrubber_reads_the_hue_at_a_position() {
        let (tiles, _) = layout(&[1.0, 1.0, 1.0], 220.0, 1, 0.0, 0.0, 0.0);
        let hues = [Some(10.0), Some(120.0), Some(300.0)];
        assert_eq!(hue_at(&tiles, &hues, 0.0), Some(Some(10.0)));
        assert_eq!(hue_at(&tiles, &hues, 230.0), Some(Some(120.0)));
        assert_eq!(hue_at(&tiles, &hues, 999.0), Some(Some(300.0)));
        let neutral = [Some(10.0), None, Some(300.0)];
        assert_eq!(hue_at(&tiles, &neutral, 230.0), Some(None));
        assert_eq!(hue_at(&[], &[], 0.0), None);
    }

    /// Exhaustive bounded proof of the stream's contract: for every aspect
    /// vector of 1-4 tiles drawn from the wall's clamp points and 1-3 columns,
    /// every tile is placed exactly once, in its own column, inside the inset
    /// content width, and no two tiles in a column overlap. Enumerating the
    /// whole bounded domain is cheap in `cargo test` and needs no model checker.
    #[test]
    fn the_stream_holds_over_every_bounded_input() {
        let choices = [MIN_ASPECT, 1.0, 1.4, MAX_ASPECT];
        for tiles in 1..=4usize {
            let mut aspects = vec![1.0f32; tiles];
            loop {
                for columns in 1..=3usize {
                    let (placed, bottom) = layout(&aspects, 480.0, columns, 8.0, 24.0, 16.0);
                    assert_eq!(placed.len(), tiles, "{aspects:?} x {columns}");
                    let inset = 24.0;
                    let column_width = column_width(480.0, columns, 8.0, inset);
                    let mut seen = vec![false; tiles];
                    let mut columns_tiles: Vec<Vec<&super::TileRect>> = vec![Vec::new(); columns];
                    for tile in &placed {
                        assert!(!seen[tile.index], "{aspects:?}: placed once");
                        seen[tile.index] = true;
                        assert!(tile.column < columns, "{aspects:?}: column in range");
                        assert!(tile.x >= inset, "{aspects:?}: left inset");
                        assert!(
                            tile.x + tile.w <= 480.0 - inset + 1.0,
                            "{aspects:?}: right inset"
                        );
                        assert!(tile.y >= 16.0, "{aspects:?}: below the top");
                        assert!(tile.y + tile.h <= bottom + 0.5, "{aspects:?}: wall height");
                        assert!(
                            (tile.w - column_width.round()).abs() <= 1.0,
                            "{aspects:?}: one column width"
                        );
                        columns_tiles[tile.column].push(tile);
                    }
                    assert!(seen.iter().all(|seen| *seen), "{aspects:?}: all placed");
                    for column in &mut columns_tiles {
                        column.sort_by(|left, right| left.y.partial_cmp(&right.y).unwrap());
                        for pair in column.windows(2) {
                            assert!(
                                pair[1].y >= pair[0].y + pair[0].h - 0.01,
                                "{aspects:?}: columns must not overlap"
                            );
                        }
                    }
                }
                // Odometer over the aspect choices.
                let mut position = tiles;
                let mut wrapped = true;
                while position > 0 {
                    position -= 1;
                    let current = aspects[position];
                    let next = choices.iter().position(|c| *c > current + 0.001);
                    if let Some(next) = next {
                        aspects[position] = choices[next];
                        wrapped = false;
                        break;
                    }
                    aspects[position] = choices[0];
                }
                if wrapped {
                    break;
                }
            }
        }
    }

    #[test]
    fn tile_height_rounds_and_stays_positive() {
        assert!(tile_height(1.0, 200.0) >= 199.0);
        assert!(tile_height(1.0, 0.0) >= 1.0);
        assert!(tile_height(f32::NAN, 100.0) > 0.0);
    }
}
