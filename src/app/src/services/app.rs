use anyhow::{bail, Context, Result};
use eterea_core::{BackupInfo, Database, IntegrityReport, RestoreSummary};
use std::path::{Path, PathBuf};

mod directory_detail;
mod discovery;
mod export;
mod gallery;
mod history;
mod import;
mod import_preview;
mod mutations;
mod query;
mod saved_searches;
#[cfg(feature = "semantic")]
mod semantic;
mod suggestions;

#[cfg(test)]
mod tests;

pub struct AppServices {
    db: Database,
    /// Path of the file-backed archive, when there is one; backups and restore
    /// need it. In-memory archives (tests/previews) leave this `None`.
    db_path: Option<PathBuf>,
    /// Loaded lazily on the first semantic query; the model is large, so a
    /// reader who never turns semantic search on never pays for it.
    #[cfg(feature = "semantic")]
    embedder: std::sync::Mutex<Option<eterea_core::semantic_model::Embedder>>,
    /// Decoded vector matrix, reloaded only when the stored index changes.
    #[cfg(feature = "semantic")]
    vector_cache: std::sync::Mutex<Option<semantic::VectorCache>>,
    /// The SigLIP text tower for image search, loaded on the first image
    /// query. `None` also covers "the export is not installed", which leaves
    /// the image list empty instead of failing the feed.
    #[cfg(feature = "semantic")]
    siglip: std::sync::Mutex<Option<eterea_core::siglip_model::SiglipText>>,
    /// Decoded image-vector matrix; reloaded when the stored index changes.
    #[cfg(feature = "semantic")]
    media_vectors: std::sync::Mutex<Option<semantic::MediaVectorCache>>,
}

impl AppServices {
    pub fn open_default() -> Result<Self> {
        let path = Database::default_path();
        let db = Database::open(&path).context("failed to open default eterea database")?;
        Ok(Self {
            db,
            db_path: Some(path),
            #[cfg(feature = "semantic")]
            embedder: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            vector_cache: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            siglip: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            media_vectors: std::sync::Mutex::new(None),
        })
    }

    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::open(path)
            .with_context(|| format!("failed to open database at {}", path.display()))?;
        Ok(Self {
            db,
            db_path: Some(path.to_path_buf()),
            #[cfg(feature = "semantic")]
            embedder: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            vector_cache: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            siglip: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            media_vectors: std::sync::Mutex::new(None),
        })
    }

    pub fn open_memory() -> Result<Self> {
        let db = Database::open_memory().context("failed to open in-memory database")?;
        Ok(Self {
            db,
            db_path: None,
            #[cfg(feature = "semantic")]
            embedder: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            vector_cache: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            siglip: std::sync::Mutex::new(None),
            #[cfg(feature = "semantic")]
            media_vectors: std::sync::Mutex::new(None),
        })
    }

    /// Write a consistent manual copy of the archive beside the database.
    pub fn backup_now(&self) -> Result<BackupInfo> {
        let Some(path) = self.db_path.as_deref() else {
            bail!("backups need a file-backed archive");
        };
        Ok(self.db.backup_now(path)?)
    }

    /// Copies already on disk, newest first.
    pub fn backup_list(&self) -> Result<Vec<BackupInfo>> {
        let Some(path) = self.db_path.as_deref() else {
            bail!("backups need a file-backed archive");
        };
        Ok(Database::list_backups(path)?)
    }

    /// Run SQLite's integrity and foreign-key checks.
    pub fn integrity_check(&self) -> Result<IntegrityReport> {
        Ok(self.db.integrity_check()?)
    }

    /// Replace the live archive with a validated backup copy.
    pub fn restore_backup(&mut self, path: &Path) -> Result<RestoreSummary> {
        let summary = self.db.restore_from(path)?;
        Ok(summary)
    }

    /// Number of recoverable deleted posts.
    pub fn trash_count(&self) -> Result<i64> {
        Ok(self.db.trash_count()?)
    }

    /// Restore the newest deleted post from the trash.
    pub fn restore_deleted(&self) -> Result<Option<eterea_core::Bookmark>> {
        Ok(self.db.restore_latest_trash()?)
    }

    /// Drop every recoverable deletion.
    pub fn empty_trash(&self) -> Result<usize> {
        Ok(self.db.empty_trash()?)
    }
}
