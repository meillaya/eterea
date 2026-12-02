//! Palette and hue analysis for saved media.
//!
//! The gallery orders images by a hue that is stable across light/dark themes,
//! so it is computed once from the pixels and stored: a median-cut palette in
//! CIE Lab (D65), a chroma-weighted circular mean hue, and a lightness. Pure
//! conversion and quantisation live here so they can be tested without an
//! image decoder; callers hand in RGBA pixels already scaled down.

/// One palette bucket: a weighted mean colour in CIE Lab (D65).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaletteColor {
    pub lab: [f32; 3],
    /// Share of the sampled pixels, in (0, 1].
    pub weight: f32,
}

/// An image's palette and the gallery sort key derived from it.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaPalette {
    /// Circular mean hue in degrees, `None` for a low-chroma (mono) image.
    pub hue: Option<f32>,
    /// Chroma of the weighted palette, in Lab units.
    pub chroma: f32,
    /// Weighted mean lightness, 0..100.
    pub lightness: f32,
    pub colors: Vec<PaletteColor>,
}

/// Saturated sRGB for a hue angle, for the gallery's spectrum rail and its
/// current-hue swatch. `hue` wraps; the value/saturation pair keeps every stop
/// legible on the light and dark surfaces.
pub fn hue_rgb(hue: f32) -> [u8; 3] {
    let hue = if hue.is_finite() {
        hue.rem_euclid(360.0)
    } else {
        0.0
    };
    let (saturation, value) = (0.62f32, 0.95f32);
    let sector = hue / 60.0;
    let index = sector.floor() as i32;
    let fraction = sector - index as f32;
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - saturation * fraction);
    let t = value * (1.0 - saturation * (1.0 - fraction));
    let (red, green, blue) = match index.rem_euclid(6) {
        0 => (value, t, p),
        1 => (q, value, p),
        2 => (p, value, t),
        3 => (p, q, value),
        4 => (t, p, value),
        _ => (value, p, q),
    };
    [
        (red * 255.0).round() as u8,
        (green * 255.0).round() as u8,
        (blue * 255.0).round() as u8,
    ]
}

/// Chroma below this is treated as monochrome for sorting. index-n2 uses ~12
/// for its "mono" colour mode; the same threshold keeps near-greys out of the
/// hue spectrum.
pub const MONO_CHROMA: f32 = 12.0;

/// Maximum palette entries kept per image.
pub const MAX_PALETTE_COLORS: usize = 12;

/// sRGB (0..=255) to linear light.
pub fn srgb_to_linear(channel: u8) -> f32 {
    let value = f32::from(channel) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB to CIE Lab (D65 white point).
pub fn rgb_to_lab(rgb: [u8; 3]) -> [f32; 3] {
    let r = srgb_to_linear(rgb[0]);
    let g = srgb_to_linear(rgb[1]);
    let b = srgb_to_linear(rgb[2]);

    let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b;
    let z = 0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b;

    // D65 reference white.
    let fx = lab_curve(x / 0.950_47);
    let fy = lab_curve(y);
    let fz = lab_curve(z / 1.088_83);

    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn lab_curve(value: f32) -> f32 {
    const EPSILON: f32 = 0.008_856;
    if value > EPSILON {
        value.cbrt()
    } else {
        (7.787 * value) + (16.0 / 116.0)
    }
}

/// Lab to LCh: lightness, chroma, hue in degrees.
pub fn lab_to_lch(lab: [f32; 3]) -> (f32, f32, f32) {
    let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
    let hue = lab[2].atan2(lab[1]).to_degrees().rem_euclid(360.0);
    (lab[0], chroma, hue)
}

/// Circular mean of hue angles, weighted; `None` when the total weight is zero.
///
/// Angles are in degrees and wrap at 360, so a palette with red on both sides
/// of 0 degrees averages to red instead of magenta.
pub fn circular_mean_hue(angles: &[(f32, f32)]) -> Option<f32> {
    let mut x = 0.0f64;
    let mut y = 0.0f64;
    for (hue, weight) in angles {
        if *weight <= 0.0 || !hue.is_finite() {
            continue;
        }
        let radians = f64::from(*hue).to_radians();
        x += f64::from(*weight) * radians.cos();
        y += f64::from(*weight) * radians.sin();
    }
    if x.abs() < 1e-12 && y.abs() < 1e-12 {
        return None;
    }
    Some((y.atan2(x).to_degrees() as f32).rem_euclid(360.0))
}

/// Median-cut quantisation over RGBA pixels.
///
/// Fully transparent pixels are ignored. The result has at most `max_colors`
/// buckets whose weights sum to 1; an empty input returns an empty palette.
pub fn quantize(pixels: &[[u8; 4]], max_colors: usize) -> Vec<PaletteColor> {
    let max_colors = max_colors.clamp(1, MAX_PALETTE_COLORS);
    let mut histogram = [0u32; 32 * 32 * 32];
    let mut total = 0u32;
    for px in pixels {
        if px[3] < 128 {
            continue;
        }
        // 5 bits per channel keeps the histogram small and the buckets stable.
        let index = ((u32::from(px[0]) >> 3) << 10)
            | ((u32::from(px[1]) >> 3) << 5)
            | (u32::from(px[2]) >> 3);
        histogram[index as usize] += 1;
        total += 1;
    }
    if total == 0 {
        return Vec::new();
    }

    let mut cells: Vec<Cell> = histogram
        .iter()
        .enumerate()
        .filter(|(_, count)| **count > 0)
        .map(|(index, count)| Cell {
            rgb: cell_rgb(index),
            count: *count,
        })
        .collect();
    cells.sort_by_key(|cell| cell.rgb);

    let mut buckets = vec![Bucket {
        cells,
        count: total,
    }];
    while buckets.len() < max_colors {
        let Some((position, _)) = buckets
            .iter()
            .enumerate()
            .filter(|(_, bucket)| bucket.splittable())
            .max_by(|(_, left), (_, right)| {
                left.score()
                    .partial_cmp(&right.score())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        else {
            break;
        };
        let bucket = buckets.swap_remove(position);
        let (left, right) = bucket.split();
        buckets.push(left);
        buckets.push(right);
    }

    let mut colors = Vec::with_capacity(buckets.len());
    for bucket in &buckets {
        colors.push(PaletteColor {
            lab: rgb_to_lab(bucket.mean_rgb()),
            weight: bucket.count as f32 / total as f32,
        });
    }
    colors.sort_by(|left, right| {
        right
            .weight
            .partial_cmp(&left.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    colors
}

/// Analyse an image's RGBA pixels into a palette and gallery sort key.
pub fn analyse(pixels: &[[u8; 4]], max_colors: usize) -> MediaPalette {
    let colors = quantize(pixels, max_colors);
    if colors.is_empty() {
        return MediaPalette {
            hue: None,
            chroma: 0.0,
            lightness: 0.0,
            colors,
        };
    }
    let mut chroma_total = 0.0f32;
    let mut lightness_total = 0.0f32;
    let mut hue_samples = Vec::new();
    for color in &colors {
        let (lightness, chroma, hue) = lab_to_lch(color.lab);
        lightness_total += lightness * color.weight;
        chroma_total += chroma * color.weight;
        if chroma >= MONO_CHROMA {
            hue_samples.push((hue, color.weight * chroma));
        }
    }
    MediaPalette {
        hue: circular_mean_hue(&hue_samples),
        chroma: chroma_total,
        lightness: lightness_total,
        colors,
    }
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    rgb: [u8; 3],
    count: u32,
}

#[derive(Debug)]
struct Bucket {
    cells: Vec<Cell>,
    count: u32,
}

impl Bucket {
    fn splittable(&self) -> bool {
        self.cells.len() > 1 && self.range() > 0
    }

    fn range(&self) -> u8 {
        (0..3)
            .map(|channel| {
                let low = self
                    .cells
                    .iter()
                    .map(|cell| cell.rgb[channel])
                    .min()
                    .unwrap_or(0);
                let high = self
                    .cells
                    .iter()
                    .map(|cell| cell.rgb[channel])
                    .max()
                    .unwrap_or(0);
                high - low
            })
            .max()
            .unwrap_or(0)
    }

    /// Widest channel range times pixel count: split the busiest, widest bucket.
    fn score(&self) -> f32 {
        f32::from(self.range()) * self.count as f32
    }

    fn split(mut self) -> (Self, Self) {
        let channel = (0..3)
            .max_by_key(|index| {
                let low = self
                    .cells
                    .iter()
                    .map(|cell| cell.rgb[*index])
                    .min()
                    .unwrap_or(0);
                let high = self
                    .cells
                    .iter()
                    .map(|cell| cell.rgb[*index])
                    .max()
                    .unwrap_or(0);
                high - low
            })
            .unwrap_or(0);
        self.cells.sort_by_key(|cell| cell.rgb[channel]);
        let half = self.count / 2;
        let mut running = 0u32;
        let mut split_at = self.cells.len() / 2;
        for (position, cell) in self.cells.iter().enumerate() {
            running += cell.count;
            if running >= half {
                split_at = (position + 1).clamp(1, self.cells.len().saturating_sub(1));
                break;
            }
        }
        let right_cells = self.cells.split_off(split_at);
        let left_count: u32 = self.cells.iter().map(|cell| cell.count).sum();
        let right_count: u32 = right_cells.iter().map(|cell| cell.count).sum();
        (
            Self {
                cells: self.cells,
                count: left_count,
            },
            Self {
                cells: right_cells,
                count: right_count,
            },
        )
    }

    fn mean_rgb(&self) -> [u8; 3] {
        let mut sum = [0u64; 3];
        let mut weight = 0u64;
        for cell in &self.cells {
            for (total, channel) in sum.iter_mut().zip(cell.rgb) {
                *total += u64::from(channel) * u64::from(cell.count);
            }
            weight += u64::from(cell.count);
        }
        if weight == 0 {
            return [0, 0, 0];
        }
        [
            (sum[0] / weight) as u8,
            (sum[1] / weight) as u8,
            (sum[2] / weight) as u8,
        ]
    }
}

fn cell_rgb(index: usize) -> [u8; 3] {
    // Expand 5-bit cells back to the middle of their 8-bit range.
    let r = ((index >> 10) & 31) as u8;
    let g = ((index >> 5) & 31) as u8;
    let b = (index & 31) as u8;
    [
        (u16::from(r) * 255 / 31) as u8,
        (u16::from(g) * 255 / 31) as u8,
        (u16::from(b) * 255 / 31) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::{analyse, circular_mean_hue, lab_to_lch, quantize, rgb_to_lab, MONO_CHROMA};

    fn rgba(rgb: [u8; 3]) -> [u8; 4] {
        [rgb[0], rgb[1], rgb[2], 255]
    }

    #[test]
    fn lab_conversion_lands_known_hues() {
        let (_, _, red_hue) = lab_to_lch(rgb_to_lab([255, 0, 0]));
        let (_, _, green_hue) = lab_to_lch(rgb_to_lab([0, 255, 0]));
        let (_, _, blue_hue) = lab_to_lch(rgb_to_lab([0, 0, 255]));
        assert!((red_hue - 40.0).abs() < 8.0, "red hue {red_hue}");
        assert!((green_hue - 136.0).abs() < 8.0, "green hue {green_hue}");
        assert!((blue_hue - 306.0).abs() < 8.0, "blue hue {blue_hue}");
    }

    #[test]
    fn circular_mean_wraps_around_red() {
        let mean = circular_mean_hue(&[(350.0, 1.0), (10.0, 1.0)]).unwrap();
        assert!(mean < 5.0 || mean > 355.0, "mean {mean}");
    }

    #[test]
    fn quantize_finds_a_dominant_colour_and_normalizes_weights() {
        let pixels: Vec<[u8; 4]> = (0..100).map(|_| rgba([200, 30, 30])).collect();
        let palette = quantize(&pixels, 4);
        assert!(!palette.is_empty());
        assert!((palette[0].weight - 1.0).abs() < 1e-6);
        let (_, chroma, hue) = lab_to_lch(palette[0].lab);
        assert!(chroma > MONO_CHROMA);
        assert!((hue - 40.0).abs() < 10.0, "hue {hue}");
    }

    #[test]
    fn grey_images_have_no_hue() {
        let pixels: Vec<[u8; 4]> = (0..100).map(|_| rgba([128, 128, 128])).collect();
        let analysis = analyse(&pixels, 4);
        assert_eq!(analysis.hue, None);
        assert!(analysis.chroma < MONO_CHROMA);
    }

    #[test]
    fn transparent_and_empty_inputs_are_safe() {
        let transparent: Vec<[u8; 4]> = vec![[255, 0, 0, 0], [0, 255, 0, 10]];
        assert!(quantize(&transparent, 4).is_empty());
        assert_eq!(analyse(&[], 4).hue, None);
        assert_eq!(quantize(&[], 4), Vec::new());
    }

    #[test]
    fn palette_is_bounded_and_weights_sum_to_one() {
        let mut pixels = Vec::new();
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                pixels.push(rgba([r, g, 128]));
            }
        }
        let palette = quantize(&pixels, 8);
        assert!(palette.len() <= 8);
        let sum: f32 = palette.iter().map(|color| color.weight).sum();
        assert!((sum - 1.0).abs() < 1e-4, "sum {sum}");
    }
}

#[cfg(test)]
mod hue_tests {
    #[test]
    fn hue_colours_land_where_expected() {
        let red = super::hue_rgb(0.0);
        let green = super::hue_rgb(120.0);
        let blue = super::hue_rgb(240.0);
        assert!(red[0] > red[1] && red[0] > red[2], "0 is red");
        assert!(green[1] > green[0] && green[1] > green[2], "120 is green");
        assert!(blue[2] > blue[0] && blue[2] > blue[1], "240 is blue");
        assert_eq!(super::hue_rgb(360.0), red, "hue wraps at a full turn");
        assert_eq!(super::hue_rgb(-120.0), blue, "negative hue wraps");
    }
}
