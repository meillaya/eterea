//! eterea Core - Lightning-fast Twitter bookmarks manager
//!
//! This library provides the core functionality for ingesting, processing,
//! storing, and searching Twitter bookmarks with maximum performance.

pub mod error;
pub mod ingestion;
pub mod models;
pub mod search;
#[cfg(feature = "semantic")]
pub mod semantic_model;
#[cfg(feature = "semantic")]
pub mod siglip_model;
pub mod storage;

pub use error::{Error, Result};

/// Directory of the durable offline image vault.
///
/// Precedence: `ETEREA_VAULT_DIR`, then a `media-vault` directory beside the
/// archive named by `ETEREA_DB`, then the platform data directory. Tooling
/// that points the archive at a copy therefore gets an isolated vault too.
pub fn media_vault_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("ETEREA_VAULT_DIR") {
        return std::path::PathBuf::from(dir);
    }
    if let Some(db) = std::env::var_os("ETEREA_DB") {
        let db = std::path::PathBuf::from(db);
        if let Some(parent) = db.parent() {
            return parent.join("media-vault");
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("eterea")
        .join("media-vault")
}

/// Directory of the derived wall thumbnails.
///
/// Precedence: `ETEREA_THUMBS_DIR`, then a `media-thumbs` directory beside the
/// vault. Thumbnails are regenerable from the vault, so deleting the directory
/// only costs one decode per image; it is never the only copy of anything.
pub fn media_thumbs_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("ETEREA_THUMBS_DIR") {
        return std::path::PathBuf::from(dir);
    }
    media_vault_dir()
        .parent()
        .map(|parent| parent.join("media-thumbs"))
        .unwrap_or_else(|| media_vault_dir().join("thumbs"))
}

/// Directory of the bounded image cache.
///
/// Precedence: `ETEREA_CACHE_DIR`, then the platform cache directory. The
/// offline vault lives elsewhere (see [`media_vault_dir`]); clearing this
/// directory never removes vaulted images.
pub fn media_cache_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("ETEREA_CACHE_DIR") {
        return std::path::PathBuf::from(dir);
    }
    dirs::cache_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("eterea")
}

pub use ingestion::{IngestReport, Ingester, ParseReport, SkippedRow};
pub use models::{
    Bookmark, BookmarkBuilder, HistoryDetail, HistoryEvent, HistoryItem, HistoryKind, HistoryState,
    HistorySummary, LinkEntity, LinkKind, Media, MediaType, QuotedTweet, TagColor, TagMutation,
    UndoResult,
};
pub use storage::{
    media_lookup_keys, BackupInfo, BookmarkQuery, BookmarkSelection, Database, ExportFormat,
    ExportRequest, ExportScope, ExportSummary, GalleryItem, GalleryOrder, HashtagBridgeItem,
    HashtagBridgeReport, IntegrityReport, MediaByteStore, MediaEmbedding, MediaHit, PendingMedia,
    RestoreSummary, TagRenameReport, TagSuggestion, VaultTarget, VaultTargetKind, DEFAULT_MODEL,
    HYBRID_CANDIDATES, IMAGE_MIN_SIMILARITY, IMAGE_WEIGHT, RRF_RANK_CONSTANT, SEMANTIC_WEIGHT,
};
