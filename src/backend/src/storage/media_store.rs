//! Two-tier image byte store for the offline index and embedding passes.
//!
//! The media manager writes new network fetches into the durable vault first
//! and only falls back to the bounded cache. These passes mirror that order:
//! read the vault first, then the cache, and persist fetched bytes back so a
//! completed `--fetch` pass also makes the images available offline.

use crate::Result;
use eterea_media::{CacheKey, DiskCache, DiskCacheConfig, ImageKind, MediaVault};
use std::path::PathBuf;
use tracing::warn;

/// Borrowed view over the durable vault and optional bounded cache.
#[derive(Debug)]
pub struct MediaByteStore {
    vault: MediaVault,
    cache: Option<DiskCache>,
}

impl MediaByteStore {
    /// Open the durable vault at `vault_dir` and the bounded cache at
    /// `cache_dir`. A cache that cannot be opened is treated as disabled; the
    /// vault still serves and stores bytes.
    pub fn open(vault_dir: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Result<Self> {
        let vault_dir = vault_dir.into();
        let vault = MediaVault::open(&vault_dir).map_err(|error| {
            crate::Error::Other(format!(
                "failed to open the media vault at {}: {error}",
                vault_dir.display()
            ))
        })?;
        let cache_dir = cache_dir.into();
        let cache = match DiskCache::open(DiskCacheConfig::new(&cache_dir)) {
            Ok(cache) => Some(cache),
            Err(error) => {
                warn!(
                    target: "eterea::media",
                    path = %cache_dir.display(),
                    %error,
                    "media cache unavailable; using the vault only"
                );
                None
            }
        };
        Ok(Self { vault, cache })
    }

    /// Look up one image: the durable vault first, then the bounded cache. A
    /// cache hit is promoted into the vault so it becomes permanent.
    pub fn get(&self, key: &CacheKey) -> Option<Vec<u8>> {
        if let Some(bytes) = self.vault.get(key) {
            return Some(bytes);
        }
        let bytes = self.cache.as_ref()?.get(key)?;
        self.vault.insert(key, &bytes);
        Some(bytes)
    }

    /// Look up the first candidate key that hits, checking the vault before
    /// the cache for each key.
    pub fn get_any(&self, keys: &[CacheKey]) -> Option<(CacheKey, Vec<u8>)> {
        for key in keys {
            if let Some(bytes) = self.get(key) {
                return Some((*key, bytes));
            }
        }
        None
    }

    /// Persist freshly fetched bytes: vault first, cache only when the vault
    /// could not store them. Returns whether either store accepted the bytes.
    pub fn store(&self, key: &CacheKey, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        if self.vault.insert(key, bytes) {
            return true;
        }
        self.cache
            .as_ref()
            .is_some_and(|cache| cache.insert(key, bytes))
    }
}

/// Cache keys that may hold an imported media URL: the large and small X
/// renditions the shell requests, plus the raw exported URL.
///
/// X image URLs carry their rendition in a `name` query parameter; the app
/// requests `large` for the feed and `small` for the wall, while an imported
/// row often stores the URL without that parameter. Looking up every rendition
/// lets these passes find bytes in a populated vault instead of re-fetching.
pub fn media_lookup_keys(kind: ImageKind, url: &str) -> Vec<CacheKey> {
    let trimmed = url.trim();
    let mut urls: Vec<String> = Vec::new();
    for candidate in [
        eterea_logic::media_url::best_media_url(trimmed),
        eterea_logic::gallery::small_media_url(trimmed),
        trimmed.to_string(),
    ] {
        if !candidate.is_empty() && !urls.contains(&candidate) {
            urls.push(candidate);
        }
    }
    urls.into_iter()
        .map(|candidate| CacheKey::for_request(kind, &candidate))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use eterea_media::{DiskCache, DiskCacheConfig, ImageKind};

    fn key(url: &str) -> CacheKey {
        CacheKey::for_request(ImageKind::Image, url)
    }

    #[test]
    fn reads_vault_first_falls_back_to_cache_and_persists_fetches() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        let cache_dir = dir.path().join("cache");
        let cached = key("https://pbs.twimg.com/media/from-cache.jpg");
        let fetched = key("https://pbs.twimg.com/media/fetched.jpg");

        {
            let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir)).unwrap();
            assert!(cache.insert(&cached, b"cached bytes"));
        }
        let store = MediaByteStore::open(&vault_dir, &cache_dir).unwrap();
        assert_eq!(
            store.get(&cached).as_deref(),
            Some(b"cached bytes".as_slice())
        );
        assert_eq!(
            MediaVault::open(&vault_dir)
                .unwrap()
                .get(&cached)
                .as_deref(),
            Some(b"cached bytes".as_slice()),
            "a cache hit is promoted into the durable vault"
        );

        // The vault wins when both tiers hold different bytes for one key.
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir)).unwrap();
        assert!(cache.insert(&cached, b"stale cache bytes"));
        assert_eq!(
            store.get(&cached).as_deref(),
            Some(b"cached bytes".as_slice())
        );

        // Fetched bytes are written to the vault, not a second cache copy.
        assert!(store.store(&fetched, b"fetched bytes"));
        let vault = MediaVault::open(&vault_dir).unwrap();
        assert_eq!(
            vault.get(&fetched).as_deref(),
            Some(b"fetched bytes".as_slice())
        );
        assert!(!store.store(&fetched, b""));
    }

    #[test]
    fn lookup_keys_find_a_vault_rendition_for_an_imported_url() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        let cache_dir = dir.path().join("cache");
        let raw_url = "https://pbs.twimg.com/media/abc.jpg";
        let large_url = eterea_logic::media_url::best_media_url(raw_url);
        let large_key = CacheKey::for_request(ImageKind::Image, &large_url);
        {
            let vault = MediaVault::open(&vault_dir).unwrap();
            assert!(vault.insert(&large_key, b"large rendition"));
        }
        let store = MediaByteStore::open(&vault_dir, &cache_dir).unwrap();
        let keys = media_lookup_keys(ImageKind::Image, raw_url);
        assert!(keys.contains(&large_key));
        let (found_key, bytes) = store.get_any(&keys).expect("vault rendition found");
        assert_eq!(found_key, large_key);
        assert_eq!(bytes, b"large rendition");
    }
}
