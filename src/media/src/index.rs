//! Media bytes to gallery analysis and embedding pixels.
//!
//! This is the decoding half of the media index: it reuses the crate's network
//! trust boundary for fetching and only ever hands decoded pixels to pure
//! palette/embedding code. Nothing here writes to SQLite or a cache.

use crate::http::HttpClient;
use crate::image_decode::{decode_limits, output_fits_budget};
use crate::url::is_allowed_media_url;
use crate::MediaError;
use eterea_logic::palette::{analyse, MediaPalette, MAX_PALETTE_COLORS};
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader};
use std::io::Cursor;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Side of the downscaled image used for palette analysis. Small enough that
/// even a 12k-image pass is cheap, large enough that narrow colour accents
/// survive.
pub const PALETTE_SAMPLE_SIDE: u32 = 128;

/// Default cap for one image fetched for indexing; the display path uses 32 MiB.
pub const MAX_INDEX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Fetch one image over the crate's safe HTTPS path, without cookies/referrer.
pub fn fetch_image_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, MediaError> {
    IndexFetcher::new().fetch(url, max_bytes)
}

/// A reusable fetcher for media-index passes.
///
/// One client keeps one TLS connection pool: a pass over thousands of images
/// reuses a connection to the CDN instead of paying a handshake for every
/// image. The fetcher is `Send` and cheap to clone per worker thread.
pub struct IndexFetcher {
    client: HttpClient,
}

impl IndexFetcher {
    /// Open one client (with its connection pool) for a whole pass.
    pub fn new() -> Self {
        Self {
            client: HttpClient::new(Duration::from_secs(20)),
        }
    }

    /// Fetch one image, applying the crate's URL and byte-size policy.
    pub fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, MediaError> {
        if !is_allowed_media_url(url) {
            return Err(MediaError::UnsafeUrl);
        }
        self.client
            .fetch_bytes(url, &AtomicBool::new(false), max_bytes)
    }
}

impl Default for IndexFetcher {
    fn default() -> Self {
        Self::new()
    }
}

/// One indexed image: the palette the gallery sorts by and the intrinsic size
/// the masonry needs, so tiles keep their real aspect instead of a square crop.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaAnalysis {
    /// Hue/chroma/lightness and palette for the colour gallery.
    pub palette: MediaPalette,
    /// Intrinsic width in pixels, for the masonry aspect ratio.
    pub width: u32,
    /// Intrinsic height in pixels.
    pub height: u32,
}

/// Decode an image, reduce it to a palette, and report its pixel size.
pub fn analyse_image(bytes: &[u8]) -> Result<MediaAnalysis, MediaError> {
    let image = decode(bytes)?;
    let (width, height) = (image.width(), image.height());
    let sample = image.thumbnail(PALETTE_SAMPLE_SIDE, PALETTE_SAMPLE_SIDE);
    let rgba = sample.to_rgba8();
    let (pixels, _) = rgba.as_raw().as_chunks::<4>();
    Ok(MediaAnalysis {
        palette: analyse(pixels, MAX_PALETTE_COLORS),
        width,
        height,
    })
}

/// [`analyse_image`] without the size, for callers that only need the palette.
pub fn analyse_image_bytes(bytes: &[u8]) -> Result<MediaPalette, MediaError> {
    Ok(analyse_image(bytes)?.palette)
}

/// Decode and resize an image to the square, rescaled RGB input a retrieval
/// model expects. Returns row-major RGB floats in 0..1.
pub fn decode_rgb_square(bytes: &[u8], side: u32) -> Result<Vec<f32>, MediaError> {
    if side == 0 {
        return Err(MediaError::InvalidConfig);
    }
    // Three f32 channels per output pixel.
    ensure_output_budget(side, side, 12)?;
    let image = decode(bytes)?;
    let resized = image.resize_exact(side, side, FilterType::CatmullRom);
    let rgb = resized.to_rgb8();
    Ok(rgb
        .as_raw()
        .iter()
        .map(|value| f32::from(*value) / 255.0)
        .collect())
}

/// Decode an image and produce the centre square a retrieval model expects.
///
/// The shortest edge is scaled to `side`, then the middle `side × side` is
/// cropped, matching the model preprocessor's resize-then-centre-crop. The
/// first resize is a fast thumbnail at twice the target, so a 4000 px original
/// is not filtered at full resolution.
pub fn decode_rgb_center_square(bytes: &[u8], side: u32) -> Result<Vec<f32>, MediaError> {
    if side == 0 {
        return Err(MediaError::InvalidConfig);
    }
    // Three f32 channels per output pixel.
    ensure_output_budget(side, side, 12)?;
    let image = decode(bytes)?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err(MediaError::DecodeFailed);
    }
    // Fit the short edge to `side`: scale to at least side×side, then crop.
    let scale = f64::from(side) / f64::from(width.min(height));
    let scaled_w = ((f64::from(width) * scale).round() as u32).max(side);
    let scaled_h = ((f64::from(height) * scale).round() as u32).max(side);
    if !output_fits_budget(scaled_w, scaled_h, 4) {
        return Err(MediaError::DecodeFailed);
    }
    // A cheap thumbnail to twice the target keeps the expensive filter small.
    let preview = image.thumbnail(scaled_w.min(side * 4), scaled_h.min(side * 4));
    let resized = preview.resize_exact(scaled_w, scaled_h, FilterType::Triangle);
    let left = (scaled_w - side) / 2;
    let top = (scaled_h - side) / 2;
    let cropped = resized.crop_imm(left, top, side, side);
    let rgb = cropped.to_rgb8();
    Ok(rgb
        .as_raw()
        .iter()
        .map(|value| f32::from(*value) / 255.0)
        .collect())
}

fn decode(bytes: &[u8]) -> Result<DynamicImage, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::EmptyResponse);
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| MediaError::DecodeFailed)?;
    reader.limits(decode_limits());
    reader.decode().map_err(|_| MediaError::DecodeFailed)
}

fn ensure_output_budget(width: u32, height: u32, bytes_per_pixel: u64) -> Result<(), MediaError> {
    if output_fits_budget(width, height, bytes_per_pixel) {
        Ok(())
    } else {
        Err(MediaError::InvalidConfig)
    }
}

#[cfg(test)]
mod tests {
    use super::{analyse_image_bytes, decode_rgb_square};
    use crate::MediaError;
    use image::{ImageFormat, RgbImage};
    use std::io::Cursor;

    fn red_png() -> Vec<u8> {
        let image = RgbImage::from_pixel(16, 16, image::Rgb([200, 40, 40]));
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, ImageFormat::Png)
            .expect("encode png");
        bytes.into_inner()
    }

    #[test]
    fn analyses_a_red_image() {
        let palette = analyse_image_bytes(&red_png()).expect("analysis");
        let hue = palette.hue.expect("red has a hue");
        assert!((hue - 40.0).abs() < 12.0, "hue {hue}");
        assert!(!palette.colors.is_empty());
    }

    #[test]
    fn reports_the_intrinsic_size() {
        let analysis = super::analyse_image(&red_png()).expect("analysis");
        assert_eq!((analysis.width, analysis.height), (16, 16));
        assert!(analysis.palette.hue.is_some());
    }

    #[test]
    fn decodes_square_rgb_in_unit_range() {
        let pixels = decode_rgb_square(&red_png(), 8).expect("decode");
        assert_eq!(pixels.len(), 8 * 8 * 3);
        assert!(pixels.iter().all(|value| (0.0..=1.0).contains(value)));
        assert!(pixels[0] > pixels[1], "red channel dominates");
    }

    #[test]
    fn rejects_empty_and_garbage() {
        assert!(analyse_image_bytes(&[]).is_err());
        assert!(analyse_image_bytes(b"not an image").is_err());
        assert!(decode_rgb_square(b"nope", 4).is_err());
    }

    #[test]
    fn oversized_dimensions_are_rejected_by_the_shared_decode_limits() {
        let wide = crate::test_support::png_bytes(
            crate::image_decode::MAX_DECODE_EDGE + 1,
            1,
            [200, 40, 40, 255],
        );
        assert_eq!(
            super::analyse_image(&wide).err(),
            Some(MediaError::DecodeFailed)
        );
        assert!(decode_rgb_square(&wide, 8).is_err());
        assert!(super::decode_rgb_center_square(&wide, 8).is_err());
    }

    #[test]
    fn oversized_output_is_rejected_before_allocating() {
        let source = red_png();
        assert_eq!(
            decode_rgb_square(&source, 100_000),
            Err(MediaError::InvalidConfig)
        );
        assert_eq!(
            super::decode_rgb_center_square(&source, 100_000),
            Err(MediaError::InvalidConfig)
        );
    }
}
