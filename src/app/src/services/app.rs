use crate::types::TrashRestoreOutcome;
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
mod semantic_fusion;
mod suggestions;

#[cfg(test)]
mod tests;

/// A private hard link (or copy) of the chosen restore source, kept outside
/// the retention pool and removed when it goes out of scope.
struct StagedRestoreSource {
    path: PathBuf,
}

impl StagedRestoreSource {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagedRestoreSource {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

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
    ///
    /// The current archive is snapshotted first, so a failed or mis-picked
    /// restore cannot lose what is live now. Taking that snapshot prunes the
    /// oldest copy in the backups directory, so when the chosen source lives
    /// there and the directory is full, restore from a staged link/copy of it:
    /// the safety snapshot must not delete the backup being restored.
    pub fn restore_backup(&mut self, path: &Path) -> Result<RestoreSummary> {
        let staged = self.stage_restore_source(path)?;
        if self.db_path.is_some() {
            self.backup_now()
                .context("failed to snapshot the current archive before restoring")?;
        }
        let source = staged
            .as_ref()
            .map(StagedRestoreSource::path)
            .unwrap_or(path);
        let mut summary = self.db.restore_from(source)?;
        summary.path = path.display().to_string();
        Ok(summary)
    }

    /// Stage the chosen restore source when the pre-restore snapshot's
    /// retention pass could prune it from the backups directory.
    fn stage_restore_source(&self, source: &Path) -> Result<Option<StagedRestoreSource>> {
        let Some(db_path) = self.db_path.as_deref() else {
            return Ok(None);
        };
        let backup_dir = Database::backup_dir_for(db_path);
        let managed = match (
            std::fs::canonicalize(source),
            std::fs::canonicalize(&backup_dir),
        ) {
            (Ok(source_path), Ok(backup_dir)) => source_path.parent() == Some(backup_dir.as_path()),
            _ => false,
        };
        if !managed {
            return Ok(None);
        }
        let existing = Database::list_backups(db_path)
            .context("failed to inspect backups before restoring")?;
        if existing.len() < eterea_core::storage::AUTOMATIC_BACKUPS_KEPT {
            return Ok(None);
        }
        let pid = std::process::id();
        let mut attempt = 0u32;
        loop {
            let candidate = backup_dir.join(format!(".restore-source-{pid}-{attempt}.tmp"));
            if candidate.exists() {
                attempt += 1;
                continue;
            }
            match std::fs::hard_link(source, &candidate) {
                Ok(()) => return Ok(Some(StagedRestoreSource { path: candidate })),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    attempt += 1;
                }
                Err(_) => {
                    std::fs::copy(source, &candidate).with_context(|| {
                        format!(
                            "failed to stage restore source {} before snapshotting",
                            source.display()
                        )
                    })?;
                    return Ok(Some(StagedRestoreSource { path: candidate }));
                }
            }
        }
    }

    /// Number of recoverable deleted posts.
    pub fn trash_count(&self) -> Result<i64> {
        Ok(self.db.trash_count()?)
    }

    /// Restore the newest deleted post from the trash, distinguishing an empty
    /// trash from a conflict with a post that is already live.
    ///
    /// `restore_latest_trash` returns `None` for both an empty trash and a
    /// conflict on the newest entry (the backend rolls the restore back and
    /// leaves the entry in place). When a row is still listed the newest entry
    /// conflicted, so the reader can be told the post is already present
    /// instead of "nothing to restore".
    pub fn restore_deleted(&self) -> Result<TrashRestoreOutcome> {
        if let Some(bookmark) = self.db.restore_latest_trash()? {
            return Ok(TrashRestoreOutcome::Restored(Box::new(bookmark)));
        }
        let (entries, _total) = self.db.list_trash(0, 1)?;
        Ok(match entries.into_iter().next() {
            Some(entry) => TrashRestoreOutcome::AlreadyPresent {
                bookmark_id: entry.bookmark_id,
            },
            None => TrashRestoreOutcome::NotFound,
        })
    }

    /// Drop every recoverable deletion.
    pub fn empty_trash(&self) -> Result<usize> {
        Ok(self.db.empty_trash()?)
    }
}
