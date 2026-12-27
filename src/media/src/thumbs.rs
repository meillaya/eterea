//! Wall thumbnails: one small JPEG per picture, decoded once.
//!
//! The colour wall shows thousands of pictures at a few hundred points. The
//! original renditions are suited to a post detail view, not to a grid: a
//! single 2000 px JPEG can cost tens of milliseconds to decode, and the wall
//! needs a screenful of them at once. This store keeps the wall's working set
//! small: the first request decodes the source, writes a bounded thumbnail,
//! and every later request reads that file instead.
//!
//! Entries are derived data, not user data: a missing or corrupt thumbnail is
//! regenerated from the source bytes (the vault usually has them), and the
//! directory can be deleted at any time. Files are plain JPEGs keyed by a
//! digest of the requested URL, written atomically, never evicted.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader};

use crate::digest::hex_encode;
use crate::image_decode::decode_limits;

/// Stable identity tag for thumbnail file names.
const THUMB_TAG: &[u8] = b"eterea-media-thumbs-v1\0";
/// Longest edge of a stored wall thumbnail in pixels.
pub const THUMB_SIDE: u32 = 512;
/// JPEG quality of a stored thumbnail.
pub const THUMB_QUALITY: u8 = 82;
/// File extension of one stored thumbnail.
const THUMB_EXTENSION: &str = "jpg";

/// Occupancy of one thumbnail directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbStats {
    /// Stored thumbnails.
    pub entries: usize,
    /// Bytes on disk.
    pub bytes: u64,
}

/// A durable, derived thumbnail store beside the archive.
#[derive(Debug)]
pub struct MediaThumbs {
    root: PathBuf,
}

impl MediaThumbs {
    /// Open (or create) the thumbnail directory.
    pub fn open(dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        let root = dir.into();
        std::fs::create_dir_all(&root)?;
        sweep_temp_files(&root)?;
        Ok(Self { root })
    }

    /// Directory this store owns.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// File of the thumbnail for one requested image URL.
    pub fn path_for(&self, url: &str) -> PathBuf {
        let mut hasher = crate::digest::Sha256::new();
        hasher.update(THUMB_TAG);
        hasher.update(url.as_bytes());
        self.root.join(format!(
            "{}.{THUMB_EXTENSION}",
            hex_encode(&hasher.finish())
        ))
    }

    /// Thumbnail bytes for `url`: read the stored file, or make and store one.
    ///
    /// Returns `None` when the source cannot be decoded (an animated format, a
    /// corrupt payload) or the file cannot be written; callers then fall back to
    /// the source bytes and nothing breaks.
    pub fn ensure(&self, url: &str, source: &[u8]) -> Option<Vec<u8>> {
        let path = self.path_for(url);
        if let Ok(bytes) = std::fs::read(&path) {
            if is_valid_thumbnail(&bytes) {
                return Some(bytes);
            }
            // A truncated or foreign file is derived data: drop and rebuild.
            let _ = std::fs::remove_file(&path);
        }
        let thumbnail = make_thumbnail(source)?;
        if !write_atomically(&path, &thumbnail) {
            return None;
        }
        Some(thumbnail)
    }

    /// Read an existing thumbnail without generating one (for index passes).
    pub fn get(&self, url: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.path_for(url)).ok()?;
        is_valid_thumbnail(&bytes).then_some(bytes)
    }

    /// Make and store one thumbnail from source bytes.
    pub fn insert(&self, url: &str, source: &[u8]) -> Option<usize> {
        let thumbnail = make_thumbnail(source)?;
        let length = thumbnail.len();
        if !write_atomically(&self.path_for(url), &thumbnail) {
            return None;
        }
        Some(length)
    }

    /// Occupancy, recomputed from the owned directory.
    pub fn stats(&self) -> ThumbStats {
        let mut stats = ThumbStats::default();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return stats;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let path = entry.path();
            if metadata.is_file() && is_thumbnail_file(&path) {
                stats.entries += 1;
                stats.bytes = stats.bytes.saturating_add(metadata.len());
            }
        }
        stats
    }
}

/// Whether these bytes start with the JPEG magic bytes.
fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() > 4 && bytes.starts_with(&[0xff, 0xd8, 0xff])
}

/// Whether these bytes are a complete, decodable JPEG thumbnail.
///
/// The three magic bytes alone are not enough: a truncated or corrupt file
/// with that prefix must be regenerated rather than served forever.
fn is_valid_thumbnail(bytes: &[u8]) -> bool {
    if !is_jpeg(bytes) {
        return false;
    }
    let Ok(mut reader) = ImageReader::new(Cursor::new(bytes)).with_guessed_format() else {
        return false;
    };
    if reader.format() != Some(ImageFormat::Jpeg) {
        return false;
    }
    reader.limits(decode_limits());
    reader.decode().is_ok()
}

fn is_thumbnail_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    if name.starts_with(".tmp-") {
        return false;
    }
    path.extension().and_then(|value| value.to_str()) == Some(THUMB_EXTENSION)
}

/// Remove stale temp files left by an interrupted atomic write.
fn sweep_temp_files(root: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_temp = path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|name| name.starts_with(".tmp-"));
        if is_temp {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

/// Decode a source image and encode a bounded JPEG thumbnail.
///
/// Only the first frame of an animated source is used, and alpha is discarded:
/// the wall draws pictures, not transparency. An image already smaller than
/// [`THUMB_SIDE`] is kept at its own size rather than enlarged. The source
/// decode uses the crate's shared dimension and allocation limits; an
/// oversized or undecodable source returns `None` so the caller keeps the
/// source bytes.
///
/// AVIF is accepted by the URL/MIME gate but this crate's `image` dependency is
/// built without an AVIF decoder. AVIF is therefore rejected explicitly here
/// and the wall keeps the source bytes; it is not silently treated as a corrupt
/// image.
pub fn make_thumbnail(source: &[u8]) -> Option<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    if format == ImageFormat::Avif {
        return None;
    }
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif
    ) {
        return None;
    }
    reader.limits(decode_limits());
    let decoded = reader.decode().ok()?;
    let (width, height) = (decoded.width().max(1), decoded.height().max(1));
    let scaled = if width.max(height) > THUMB_SIDE {
        let ratio = THUMB_SIDE as f32 / width.max(height) as f32;
        let w = ((width as f32 * ratio).round() as u32).max(1);
        let h = ((height as f32 * ratio).round() as u32).max(1);
        decoded.resize_exact(w, h, FilterType::Triangle)
    } else {
        decoded
    };
    let rgb = scaled.to_rgb8();
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY);
    encoder.set_pixel_density(PixelDensity::default());
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

/// Write `bytes` to `path` through a temp file and a rename, so a concurrent
/// reader never sees a half-written thumbnail.
fn write_atomically(path: &Path, bytes: &[u8]) -> bool {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else {
        return false;
    };
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".tmp-{}-{sequence}.{}",
        std::process::id(),
        THUMB_EXTENSION
    ));
    if std::fs::write(&temp, bytes).is_err() {
        let _ = std::fs::remove_file(&temp);
        return false;
    }
    if std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(&temp);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{is_jpeg, make_thumbnail, MediaThumbs, THUMB_SIDE};
    use crate::test_support::{avif_header, png_bytes};

    fn png(width: u32, height: u32, colour: [u8; 3]) -> Vec<u8> {
        let mut image = image::RgbImage::new(width, height);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgb(colour);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    use crate::test_support::ScratchDir;
    use std::io::Cursor;

    #[test]
    fn a_thumbnail_is_bounded_and_a_jpeg() {
        let source = png(2000, 1000, [200, 30, 30]);
        let thumb = make_thumbnail(&source).expect("thumbnail");
        assert!(is_jpeg(&thumb));
        let decoded = image::load_from_memory(&thumb).unwrap();
        assert_eq!(decoded.width().max(decoded.height()), THUMB_SIDE);
        assert!(thumb.len() < source.len() / 4);
    }

    #[test]
    fn a_small_image_is_not_enlarged() {
        let thumb = make_thumbnail(&png(40, 20, [10, 90, 200])).expect("thumbnail");
        let decoded = image::load_from_memory(&thumb).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (40, 20));
    }

    #[test]
    fn an_unreadable_source_has_no_thumbnail() {
        assert!(make_thumbnail(b"not an image").is_none());
    }

    #[test]
    fn oversized_dimensions_are_rejected_by_the_shared_decode_limits() {
        let source = png_bytes(crate::image_decode::MAX_DECODE_EDGE + 1, 1, [1, 2, 3, 255]);
        assert!(
            make_thumbnail(&source).is_none(),
            "a source wider than MAX_DECODE_EDGE must not be decoded"
        );
    }

    #[test]
    fn avif_explicitly_falls_back_without_a_thumbnail() {
        assert!(make_thumbnail(&avif_header(1200, 800)).is_none());
    }

    #[test]
    fn ensure_reads_back_what_it_stored() {
        let scratch = ScratchDir::new("thumbs-readback");
        let thumbs = MediaThumbs::open(scratch.path()).unwrap();
        let url = "https://pbs.twimg.com/media/a.jpg?name=small";
        let first = thumbs.ensure(url, &png(800, 600, [30, 160, 90])).unwrap();
        let second = thumbs.ensure(url, b"garbage now").unwrap();
        assert_eq!(first, second, "the stored file wins over new source bytes");
        assert_eq!(thumbs.stats().entries, 1);
    }

    #[test]
    fn truncated_jpeg_with_magic_prefix_is_rejected_and_rebuilt() {
        let scratch = ScratchDir::new("thumbs-truncated");
        let thumbs = MediaThumbs::open(scratch.path()).unwrap();
        let url = "https://pbs.twimg.com/media/truncated.jpg";
        let source = png(800, 600, [30, 160, 90]);
        let good = make_thumbnail(&source).expect("thumbnail");
        let path = thumbs.path_for(url);
        let mut truncated = good.clone();
        truncated.truncate(24);
        assert!(truncated.starts_with(&[0xff, 0xd8, 0xff]));
        std::fs::write(&path, &truncated).expect("write truncated thumbnail");
        assert_eq!(
            thumbs.get(url),
            None,
            "magic bytes alone are not a valid thumbnail"
        );
        let rebuilt = thumbs.ensure(url, &source).expect("rebuild thumbnail");
        assert_ne!(rebuilt, truncated);
        assert!(image::load_from_memory(&rebuilt).is_ok());
        assert_eq!(std::fs::read(&path).expect("rebuilt file"), rebuilt);
    }

    #[test]
    fn open_sweeps_stale_temps_and_stats_ignore_temp_files() {
        let scratch = ScratchDir::new("thumbs-temp");
        let dir = scratch.path();
        let good = make_thumbnail(&png(40, 20, [10, 90, 200])).expect("thumbnail");
        let stale = dir.join(".tmp-123-0.jpg");
        std::fs::write(&stale, &good).expect("stale temp");
        let thumbs = MediaThumbs::open(dir).unwrap();
        assert!(!stale.exists(), "stale temp must be swept on open");

        std::fs::write(dir.join(".tmp-456-0.jpg"), &good).expect("live temp name");
        thumbs
            .insert(
                "https://pbs.twimg.com/media/temp-stats.jpg",
                &png(40, 20, [1, 2, 3]),
            )
            .expect("insert");
        let stats = thumbs.stats();
        assert_eq!(stats.entries, 1, "temp names must not be counted");
        assert!(stats.bytes > 0);
    }

    #[test]
    fn write_failures_are_reported_by_insert_and_ensure() {
        let scratch = ScratchDir::new("thumbs-write-failure");
        let thumbs = MediaThumbs::open(scratch.path()).unwrap();
        let url = "https://pbs.twimg.com/media/blocked.jpg";
        let source = png(40, 20, [10, 90, 200]);
        // Make the destination path a directory so the atomic rename fails.
        std::fs::create_dir(thumbs.path_for(url)).expect("blocking directory");
        assert!(thumbs.insert(url, &source).is_none());
        assert!(thumbs.ensure(url, &source).is_none());
    }
}
