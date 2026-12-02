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
pub use ingestion::Ingester;
pub use models::{
    Bookmark, BookmarkBuilder, HistoryDetail, HistoryEvent, HistoryItem, HistoryKind, HistoryState,
    HistorySummary, LinkEntity, LinkKind, Media, MediaType, QuotedTweet, TagColor, TagMutation,
    UndoResult,
};
pub use storage::{
    BackupInfo, BookmarkQuery, BookmarkSelection, Database, ExportFormat, ExportRequest,
    ExportScope, ExportSummary, GalleryItem, GalleryOrder, HashtagBridgeItem, HashtagBridgeReport,
    IntegrityReport, MediaEmbedding, MediaHit, PendingMedia, RestoreSummary, TagRenameReport,
    TagSuggestion, DEFAULT_MODEL, HYBRID_CANDIDATES, IMAGE_WEIGHT, RRF_RANK_CONSTANT,
    SEMANTIC_WEIGHT,
};
