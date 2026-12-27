//! Media fetching, caching and playback for eterea.
//!
//! The crate is a network trust boundary. Every URL goes through the
//! `eterea_logic` HTTPS policy in [`is_allowed_media_url`] before a socket is
//! opened: HTTPS only, no credentials, no fragments, and no private, loopback,
//! link-local or multicast hosts. Redirects are followed manually only when the
//! next hop is again a safe HTTPS URL, so a redirect can never downgrade the
//! scheme or reach a private address.
//!
//! Images are fetched by a fixed pool of blocking worker threads. Callers
//! enqueue an image by [`RequestId`] and drain [`MediaEvent`] values with
//! [`MediaManager::try_recv`]; a UI thread never blocks on the network. Queues
//! are bounded, so a burst of requests applies back pressure instead of
//! spawning threads or growing memory without limit. A request may be
//! cancelled by id; once [`MediaManager::cancel`] returns `true`, no event for
//! that request is emitted.
//!
//! An image is delivered as an [`ImagePayload`]. When the request carries a
//! display target ([`ImageRequest::target`]), a static JPEG/PNG/WebP that is
//! larger than the target is decoded and resized in the worker and delivered as
//! straight-alpha RGBA pixels, so the shell does not hold full-resolution
//! decoded images. Animated images (GIF, APNG, animated WebP), unsupported
//! formats, missing targets and payloads that cannot be resized stay encoded;
//! those carry a conservative decoded-footprint estimate so the caller can
//! budget its own decoder. The disk cache always keeps the raw encoded bytes.
//! AVIF is recognized from its ISO-BMFF header for budgeting, but this crate
//! has no AVIF decoder, so AVIF payloads are always delivered encoded and are
//! never resized or thumbnailed.
//!
//! HTTP goes through `ureq` with rustls, no cookie jar (the crate is compiled
//! without the `cookies` feature), no `Referer` header, a stable user agent, a
//! 20 second connect/header/read-stall timeout, a 32 MiB image response cap,
//! and at most four validated redirect hops. Video bodies are not capped by
//! the stall timeout alone: each bounded exchange has a wall-clock budget
//! derived from its byte cap, so a large video can finish on a slow link.
//! Environment proxy variables are ignored: every client is built with no
//! proxy, so media requests always connect directly (no proxy/SOCKS support).
//!
//! Images use an opt-in, bounded, SHA-256-addressed disk cache. A caller that
//! wants the archive to keep working offline can also supply a
//! [`MediaVault`]: a durable store beside the archive, using the same atomic
//! tamper-evident entry format with no budget and no eviction. The manager reads
//! the vault before the cache and writes network fetches there first, so a
//! fetched image stays available permanently; `MediaVault::adopt` moves an
//! existing bounded cache in without re-downloading it.
//! Bodies are validated as recognized image headers before they are promoted
//! into either store, and an unusable legacy entry is removed on read so the
//! next request refetches it. A configured cache that cannot be opened is
//! reported as [`CacheStatus::Unavailable`] while the vault and thumbnails still
//! open.
//!
//! Video downloads use [`VideoCache`]: a caller-supplied, persistent,
//! content-addressed cache (2 GiB by default) with atomic temp+rename
//! downloads, least-recently-used eviction, partial-file cleanup and
//! duplicate-download suppression. Video files are reused across plays and are
//! kept when playback stops. Completed video entries are checked as
//! structurally valid MP4 files before promotion and on lookup; a decode
//! failure evicts the entry so the next play refetches. Media bytes are never
//! written to SQLite, and no UI or Rune dependency lives here.
//!
//! Playback is local-only: [`VideoPlayer`] resolves a URL into a local file
//! through [`VideoCache`] (or a caller-supplied fallback directory), then
//! decodes frames with the external `ffmpeg` binary and plays sound with
//! `ffplay`. ffmpeg and ffplay never receive a remote URL. [`MediaTools`]
//! reports typed, actionable tool availability for the UI; when no cache is
//! supplied the player opens a private per-user fallback cache whose path is
//! exposed through [`PlaybackState::cache`] so the shell can surface the store
//! change. Sound is muted by
//! default, looping is optional, and pause/mute/volume/stop/ended/error state
//! plus current position and duration are exposed for polling. A decoder that
//! exits without producing frames is reported as [`MediaError::DecodeFailed`]
//! and never restarted, so a looping player cannot respawn a broken decoder
//! forever. Image fetches enforce the `eterea_logic` image MIME allowlist and
//! video downloads enforce a progressive-MP4/binary type gate; a disallowed
//! `Content-Type` fails with [`MediaError::UnsupportedType`] before the body is
//! read, decoded or cached.
//!
//! # Known limits
//!
//! - DNS is resolved normally, so policy checks literal host names only. A
//!   hostname that resolves to a private address is not detected (no custom
//!   resolver is installed).
//! - A blocking `ureq` read cannot be interrupted mid-syscall; cancellation is
//!   observed between redirect hops and between body chunks.
//! - Redirects with a relative `Location` are refused rather than resolved,
//!   because this crate does not depend on a URL parser.
//! - Video downloads and playback are progressive files only. There is no
//!   HLS/DASH support and no ffmpeg integration for playlists.
//! - [`VideoPlayer::stop`] and `Drop` are non-blocking: they kill ffmpeg and
//!   ffplay synchronously and detach the worker thread, which may linger for up
//!   to the HTTP timeout while a blocking download observes cancellation.
//! - Sound requires the external `ffplay` binary; there is no native audio
//!   backend dependency. Unmuting without ffplay returns
//!   [`MediaError::AudioUnavailable`].
//! - The image worker pool catches panics around one job. The shipped release
//!   profile uses unwind, so a worker panic is reported as a typed failure and
//!   does not take down the pool.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod cache;
mod digest;
mod error;
mod http;
mod image_decode;
mod index;
mod manager;
mod player;
mod request;
mod syndication;
mod thumbs;
mod tools;
mod url;
mod vault;
mod video;
mod video_cache;

#[cfg(test)]
mod test_support;

pub use cache::{CacheKey, CacheStats, DiskCache, DiskCacheConfig, DEFAULT_CACHE_BYTES};
pub use error::MediaError;
pub use index::{
    analyse_image, analyse_image_bytes, decode_rgb_center_square, decode_rgb_square,
    fetch_image_bytes, IndexFetcher, MediaAnalysis, MAX_INDEX_IMAGE_BYTES, PALETTE_SAMPLE_SIDE,
};
pub use manager::{CacheStatus, MediaManager, MediaManagerConfig};
pub use player::{
    fallback_video_cache_dir, PlaybackState, VideoCacheChoice, VideoFrame, VideoPlayer,
    VideoPlayerOptions, PLAYBACK_FPS, PLAYBACK_HEIGHT, PLAYBACK_WIDTH,
};
pub use request::{ImageKind, ImagePayload, ImageRequest, ImageSource, MediaEvent, RequestId};
pub use syndication::{
    embed_token, endpoint_url, parse_tweet_payload, tweet_id_from_url, SyndicatedAuthor,
    SyndicatedLink, SyndicatedMedia, SyndicatedMediaKind, SyndicatedQuote, SyndicatedTweet,
    SyndicatedVariant, SyndicationClient, SyndicationOutcome, MAX_SYNDICATION_BYTES,
};
pub use thumbs::{make_thumbnail, MediaThumbs, ThumbStats, THUMB_QUALITY, THUMB_SIDE};
pub use tools::{MediaTools, ToolStatus};
pub use url::is_allowed_media_url;
pub use vault::{AdoptStats, MediaVault, VaultStats, VaultVerify};
pub use video::{VideoDownload, VideoJob, DEFAULT_VIDEO_BYTES};
pub use video_cache::{
    CachedVideo, VideoCache, VideoCacheConfig, VideoCacheStats, DEFAULT_VIDEO_CACHE_BYTES,
};

/// SHA-256 of a file as lowercase hex, streamed so a large model download
/// never has to sit in memory.
pub fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = digest::Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(digest::hex_encode(&hasher.finish()))
}

/// Maximum bytes accepted for a single image response: 32 MiB.
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Per-I/O HTTP timeout (connect, response headers, and each body read) used by
/// the media worker pool and video downloads. Video bodies additionally get an
/// explicit wall-clock budget per bounded exchange.
pub const HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Maximum number of validated redirect hops followed per request.
pub const MAX_REDIRECTS: usize = 4;

/// Stable user agent sent with every media request.
pub const USER_AGENT: &str = concat!("eterea/", env!("CARGO_PKG_VERSION"));

/// Default number of image fetch worker threads.
pub const DEFAULT_WORKERS: usize = 2;

/// Upper bound applied to [`MediaManagerConfig::worker_count`].
pub const MAX_WORKERS: usize = 8;

/// Default capacity of the image request queue.
pub const DEFAULT_QUEUE_BOUND: usize = 64;

/// Default capacity of the media event queue.
pub const DEFAULT_EVENT_BOUND: usize = 256;
