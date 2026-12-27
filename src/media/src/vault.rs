//! Durable, never-evicting offline vault for fetched image bytes.
//!
//! The bounded [`crate::DiskCache`] exists to keep a session's images off the
//! network while capping disk use; it evicts the oldest entries, so an image
//! that was fetched last month may be gone. The vault is the opposite trade:
//! every image the app fetches is kept, permanently, so the archive keeps
//! working without a network.
//!
//! Storage uses the cache's tamper-evident entry format — magic, key digest,
//! payload digest, atomic temp+rename — in the caller-supplied directory. There
//! is no budget and no eviction: [`MediaVault::insert`] only fails when the
//! disk does, and [`MediaVault::clear`] is the one explicit way to remove the
//! bytes. The directory lives beside the archive (the data directory), never in
//! the cache directory, so clearing the cache cannot touch it.
//!
//! The vault is a pure byte store keyed by [`CacheKey`], i.e. by image kind and
//! exact requested URL. It holds no SQLite rows, no indexes and no decoded
//! pixels: lookup is one file read plus a SHA-256 check, and the same entry can
//! be adopted from the old cache by moving its verified bytes.

use std::path::{Path, PathBuf};

use crate::cache::{CacheKey, DiskCache};

/// Occupancy of one vault directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VaultStats {
    /// Total bytes on disk, including entry headers.
    pub bytes: u64,
    /// Number of stored entries.
    pub entries: usize,
}

/// Result of adopting the bounded cache into the vault.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdoptStats {
    /// Entries moved and verified into the vault.
    pub adopted: usize,
    /// Cache entries that could not be read (corrupt) or written (disk error).
    pub skipped: usize,
    /// Payload bytes adopted, excluding headers.
    pub bytes: u64,
}

/// Integrity report for one vault directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VaultVerify {
    /// Entries whose header, key and payload digest all check out.
    pub verified: usize,
    /// Entries that could not be parsed, read or verified.
    pub corrupted: usize,
    /// Total bytes on disk, including headers.
    pub bytes: u64,
}

/// A durable, unbounded image store.
///
/// Every read verifies the entry's key and payload digest, so a truncated or
/// tampered file is reported as a miss instead of being served. See the module
/// documentation for how it differs from the bounded cache.
pub struct MediaVault {
    store: DiskCache,
}

impl std::fmt::Debug for MediaVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaVault")
            .field("root", &self.store.root())
            .field("stats", &self.stats())
            .finish()
    }
}

impl MediaVault {
    /// Open or create the vault at `dir` (the directory itself is owned).
    pub fn open(dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        // `u64::MAX` is the "no budget" case: the cache never evicts and an
        // entry can never be larger than the budget.
        Ok(Self {
            store: DiskCache::open_at(dir.into(), u64::MAX)?,
        })
    }

    /// Directory this vault owns.
    pub fn root(&self) -> &Path {
        self.store.root()
    }

    /// Look up one image. Returns `None` on a miss or a corrupt entry.
    pub fn get(&self, key: &CacheKey) -> Option<Vec<u8>> {
        self.store.get(key)
    }

    /// Store one image permanently. Returns `false` only when the bytes are
    /// empty or the file could not be written; callers treat the vault as
    /// best-effort so a full disk never fails a fetch.
    pub fn insert(&self, key: &CacheKey, bytes: &[u8]) -> bool {
        self.store.insert(key, bytes)
    }

    /// Remove one stored image, returning whether an entry was removed.
    ///
    /// The vault never evicts on its own, but a caller that discovers a stored
    /// payload is unusable (for example a later decode failure) can remove it
    /// so the next request refetches the URL.
    pub fn remove(&self, key: &CacheKey) -> bool {
        self.store.remove(key)
    }

    /// Snapshot of occupancy.
    pub fn stats(&self) -> VaultStats {
        let stats = self.store.stats();
        VaultStats {
            bytes: stats.bytes,
            entries: stats.entries,
        }
    }

    /// Remove every stored image, keeping the owned directory.
    pub fn clear(&self) -> std::io::Result<()> {
        self.store.clear()
    }

    /// Move every readable entry of `cache` into the vault.
    ///
    /// Each entry is read through the cache's verifying read path, written
    /// atomically here, and only then removed from the cache: an interrupted
    /// adoption loses nothing. Corrupt cache entries are reported as skipped
    /// (the read path already discards them). Adoption is idempotent.
    pub fn adopt(&self, cache: &DiskCache) -> AdoptStats {
        let mut stats = AdoptStats::default();
        for (key, _, _) in cache.entry_files() {
            let Some(payload) = cache.get(&key) else {
                stats.skipped += 1;
                continue;
            };
            if self.store.insert(&key, &payload) {
                stats.adopted += 1;
                stats.bytes = stats.bytes.saturating_add(payload.len() as u64);
                cache.remove_key(&key);
            } else {
                stats.skipped += 1;
            }
        }
        stats
    }

    /// Read and verify every entry without changing it.
    pub fn verify(&self) -> VaultVerify {
        let (verified, corrupted, bytes) = self.store.verify_entries();
        VaultVerify {
            verified,
            corrupted,
            bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MediaVault;
    use crate::cache::{CacheKey, DiskCache, DiskCacheConfig};
    use crate::request::ImageKind;
    use crate::test_support::ScratchDir;

    fn key(suffix: &str) -> CacheKey {
        CacheKey::for_request(
            ImageKind::Image,
            &format!("https://pbs.twimg.com/{suffix}.jpg"),
        )
    }

    #[test]
    fn entries_persist_across_reopen_and_are_never_evicted() {
        let scratch = ScratchDir::new("vault");
        let vault = MediaVault::open(scratch.path().join("vault")).expect("open");
        assert!(vault.insert(&key("a"), b"first image"));
        assert!(vault.insert(&key("b"), b"second image"));
        assert_eq!(vault.stats().entries, 2);

        // A fresh process (new open, same directory) still has both.
        drop(vault);
        let reopened = MediaVault::open(scratch.path().join("vault")).expect("reopen");
        assert_eq!(
            reopened.get(&key("a")).as_deref(),
            Some(b"first image".as_slice())
        );
        assert_eq!(
            reopened.get(&key("b")).as_deref(),
            Some(b"second image".as_slice())
        );
        assert_eq!(reopened.stats().entries, 2);

        // Many more inserts, far past any cache budget, evict nothing: the
        // vault has no budget at all.
        for index in 0..300 {
            assert!(reopened.insert(&key(&format!("bulk-{index}")), b"x"));
        }
        assert_eq!(reopened.stats().entries, 302);
        assert!(reopened.get(&key("a")).is_some());
    }

    #[test]
    fn a_tampered_entry_is_a_miss_not_bytes() {
        let scratch = ScratchDir::new("vault");
        let vault = MediaVault::open(scratch.path().join("vault")).expect("open");
        assert!(vault.insert(&key("a"), b"trusted payload"));
        // Corrupt the payload in place, keeping the header intact.
        let path = vault.root().join(format!("{}.media", key("a").to_hex()));
        let mut bytes = std::fs::read(&path).expect("read entry");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, &bytes).expect("write corruption");
        assert_eq!(vault.verify().corrupted, 1, "the read-only report sees it");
        assert!(
            vault.get(&key("a")).is_none(),
            "a corrupt entry is never served"
        );
        assert_eq!(
            vault.stats().entries,
            0,
            "reading the corrupt entry discards it"
        );
    }

    #[test]
    fn clear_empties_only_the_vault() {
        let scratch = ScratchDir::new("vault");
        let vault = MediaVault::open(scratch.path().join("vault")).expect("open");
        assert!(vault.insert(&key("a"), b"bytes"));
        let outside = scratch.path().join("keep.txt");
        std::fs::write(&outside, b"unrelated").expect("write");
        vault.clear().expect("clear");
        assert_eq!(vault.stats().entries, 0);
        assert!(outside.is_file());
    }

    #[test]
    fn adoption_moves_verified_entries_and_is_idempotent() {
        let scratch = ScratchDir::new("vault");
        let cache = DiskCache::open(
            DiskCacheConfig::new(scratch.path().join("cache")).with_max_bytes(1024 * 1024),
        )
        .expect("cache");
        assert!(cache.insert(&key("a"), b"cached bytes"));
        assert!(cache.insert(&key("b"), b"other bytes"));

        let vault = MediaVault::open(scratch.path().join("vault")).expect("vault");
        let stats = vault.adopt(&cache);
        assert_eq!(stats.adopted, 2);
        assert_eq!(stats.skipped, 0);
        assert_eq!(stats.bytes, 23);
        assert_eq!(vault.stats().entries, 2);
        assert_eq!(cache.entry_count(), 0);

        // Nothing left to adopt; a second run is a no-op.
        let again = vault.adopt(&cache);
        assert_eq!(again.adopted, 0);
        assert_eq!(vault.stats().entries, 2);
        assert_eq!(vault.verify().verified, 2);
    }
}
