//! Bounded, cancellable image fetch worker pool.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};

use crate::cache::{CacheKey, CacheStats, DiskCache, DiskCacheConfig};
use crate::error::MediaError;
use crate::http::HttpClient;
use crate::image_decode;
use crate::request::{ImageKind, ImagePayload, ImageRequest, ImageSource, MediaEvent, RequestId};
use crate::thumbs::{MediaThumbs, ThumbStats};
use crate::url::is_allowed_media_url;
use crate::vault::{MediaVault, VaultStats};
use crate::{
    DEFAULT_EVENT_BOUND, DEFAULT_QUEUE_BOUND, DEFAULT_WORKERS, HTTP_TIMEOUT, MAX_RESPONSE_BYTES,
    MAX_WORKERS,
};

/// Configuration for [`MediaManager`].
///
/// The disk cache is opt-in: `cache` defaults to `None`. Every field is kept
/// inside a safe range by [`MediaManager::new`]; see [`MediaManager::worker_count`]
/// and [`MediaManager::cache_stats`] for the effective values.
#[derive(Debug, Clone)]
pub struct MediaManagerConfig {
    /// Number of blocking worker threads. Clamped to `1..=`[`MAX_WORKERS`].
    pub worker_count: usize,
    /// Capacity of the request queue. At least 1.
    pub queue_bound: usize,
    /// Capacity of the event queue. At least 1.
    pub event_bound: usize,
    /// Per-response byte cap. Clamped to `1..=`[`MAX_RESPONSE_BYTES`].
    pub max_response_bytes: usize,
    /// Per-I/O HTTP timeout. A zero duration falls back to [`HTTP_TIMEOUT`].
    pub timeout: Duration,
    /// Optional disk cache configuration. `None` disables the cache.
    pub cache: Option<DiskCacheConfig>,
    /// Optional durable vault directory. `None` disables permanent storage.
    pub vault: Option<std::path::PathBuf>,
    /// Optional wall-thumbnail directory. `None` disables thumbnails and every
    /// request decodes its source bytes as before.
    pub thumbs: Option<std::path::PathBuf>,
}

impl Default for MediaManagerConfig {
    fn default() -> Self {
        Self {
            worker_count: DEFAULT_WORKERS,
            queue_bound: DEFAULT_QUEUE_BOUND,
            event_bound: DEFAULT_EVENT_BOUND,
            max_response_bytes: MAX_RESPONSE_BYTES,
            timeout: HTTP_TIMEOUT,
            cache: None,
            vault: None,
            thumbs: None,
        }
    }
}

impl MediaManagerConfig {
    /// Start from the defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable the disk cache with the given configuration.
    pub fn with_cache(mut self, cache: DiskCacheConfig) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Keep every fetched image permanently under `dir` (the offline vault).
    pub fn with_vault(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.vault = Some(dir.into());
        self
    }

    /// Keep bounded wall thumbnails under `dir`.
    pub fn with_thumbs(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.thumbs = Some(dir.into());
        self
    }

    fn normalized(mut self) -> Self {
        self.worker_count = self.worker_count.clamp(1, MAX_WORKERS);
        self.queue_bound = self.queue_bound.max(1);
        self.event_bound = self.event_bound.max(1);
        self.max_response_bytes = self.max_response_bytes.clamp(1, MAX_RESPONSE_BYTES);
        if self.timeout.is_zero() {
            self.timeout = HTTP_TIMEOUT;
        }
        self
    }
}

/// State of the optional bounded image disk cache at manager start.
///
/// The manager still opens the vault and thumbnails when a configured cache
/// cannot be opened; this status lets the shell distinguish "not configured"
/// from "configured but unavailable" and report the latter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheStatus {
    /// No disk cache was configured.
    Disabled,
    /// The configured cache opened normally.
    Ready,
    /// A cache was configured but could not be opened; the manager runs with
    /// the cache disabled.
    Unavailable,
}

/// Fixed worker pool that fetches images over HTTPS.
///
/// The manager owns [`MediaManagerConfig::worker_count`] blocking threads and
/// two bounded queues: requests in, [`MediaEvent`] out. Callers submit with
/// [`Self::enqueue`], poll with [`Self::try_recv`], and may cancel by id with
/// [`Self::cancel`] or drop everything with [`Self::cancel_all`]. Dropping the
/// manager closes the request queue; workers exit after the current fetch and
/// any remaining events are discarded.
///
/// The worker pool never spawns threads per request, never blocks the caller,
/// and never writes media bytes to SQLite.
pub struct MediaManager {
    jobs: Sender<Job>,
    events: Receiver<MediaEvent>,
    shared: Arc<Shared>,
    cache: Option<Arc<DiskCache>>,
    cache_status: CacheStatus,
    vault: Option<Arc<MediaVault>>,
    thumbs: Option<Arc<MediaThumbs>>,
    config: MediaManagerConfig,
    workers: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for MediaManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaManager")
            .field("worker_count", &self.worker_count())
            .field("pending", &self.shared.pending_count())
            .field("cache", &self.cache)
            .field("cache_status", &self.cache_status)
            .field("vault", &self.vault)
            .field("thumbs", &self.thumbs)
            .finish_non_exhaustive()
    }
}

impl MediaManager {
    /// Build a manager with the real HTTPS fetcher.
    ///
    /// A configured disk cache that cannot be opened does not fail the
    /// manager: it is reported through [`Self::cache_status`] as
    /// [`CacheStatus::Unavailable`] and the vault and thumbnails still open.
    /// Returns [`MediaError::InvalidConfig`] only when a worker thread cannot
    /// be spawned.
    pub fn new(config: MediaManagerConfig) -> Result<Self, MediaError> {
        // Normalize first: the HTTP client must see the same clamped timeout
        // that the rest of the manager records.
        let config = config.normalized();
        let fetcher: Arc<dyn Fetcher> = Arc::new(HttpsFetcher {
            client: HttpClient::new(config.timeout),
        });
        Self::build(config, fetcher)
    }

    fn build(config: MediaManagerConfig, fetcher: Arc<dyn Fetcher>) -> Result<Self, MediaError> {
        let config = config.normalized();
        let (cache, cache_status) = match &config.cache {
            Some(cache_config) => match DiskCache::open(cache_config.clone()) {
                Ok(cache) => (Some(Arc::new(cache)), CacheStatus::Ready),
                Err(_) => (None, CacheStatus::Unavailable),
            },
            None => (None, CacheStatus::Disabled),
        };
        // The vault is an enhancement: a data directory that cannot be created
        // or written must never take image loading down with it.
        let vault = match &config.vault {
            Some(dir) => MediaVault::open(dir.clone()).ok().map(Arc::new),
            None => None,
        };
        // Thumbnails are derived data: a directory that cannot be created
        // disables them without touching image loading.
        let thumbs = match &config.thumbs {
            Some(dir) => MediaThumbs::open(dir.clone()).ok().map(Arc::new),
            None => None,
        };
        let (jobs, job_receiver) = bounded::<Job>(config.queue_bound);
        let (event_sender, events) = bounded::<MediaEvent>(config.event_bound);
        let shared = Arc::new(Shared::default());
        let mut workers = Vec::with_capacity(config.worker_count);
        for index in 0..config.worker_count {
            let job_receiver = job_receiver.clone();
            let event_sender = event_sender.clone();
            let shared = Arc::clone(&shared);
            let fetcher = Arc::clone(&fetcher);
            let stores = Stores {
                cache: cache.clone(),
                vault: vault.clone(),
                thumbs: thumbs.clone(),
            };
            let max_response_bytes = config.max_response_bytes;
            let handle = std::thread::Builder::new()
                .name(format!("eterea-media-{index}"))
                .spawn(move || {
                    worker_loop(
                        job_receiver,
                        event_sender,
                        shared,
                        fetcher,
                        stores,
                        max_response_bytes,
                    );
                })
                .map_err(|_| MediaError::InvalidConfig)?;
            workers.push(handle);
        }
        Ok(Self {
            jobs,
            events,
            shared,
            cache,
            cache_status,
            vault,
            thumbs,
            config,
            workers,
        })
    }

    /// Enqueue an image request by id, URL and kind, keeping the encoded bytes.
    ///
    /// The URL is checked with [`crate::is_allowed_media_url`] before the
    /// request is queued. Returns [`MediaError::UnsafeUrl`] for a rejected URL,
    /// [`MediaError::DuplicateRequest`] when the id is still outstanding,
    /// [`MediaError::QueueFull`] when the bounded queue is full, and
    /// [`MediaError::Closed`] when the manager is shutting down.
    ///
    /// This call never blocks on the network. Pass a prepared
    /// [`ImageRequest`] to [`Self::enqueue_image`] to request a display-size
    /// decode instead.
    pub fn enqueue(
        &self,
        id: impl Into<RequestId>,
        url: impl Into<String>,
        kind: ImageKind,
    ) -> Result<(), MediaError> {
        self.enqueue_image(ImageRequest::new(id, url, kind))
    }

    /// Enqueue a prepared [`ImageRequest`], including its display target.
    ///
    /// The request owns the target size, so the worker can decode static
    /// JPEG/PNG/WebP payloads at display size. Validation and error cases are
    /// the same as [`Self::enqueue`].
    pub fn enqueue_image(&self, request: ImageRequest) -> Result<(), MediaError> {
        if !is_allowed_media_url(&request.url) {
            return Err(MediaError::UnsafeUrl);
        }
        let id = request.id;
        let cancel = self.shared.register(id)?;
        let job = Job {
            request,
            cancel: Arc::clone(&cancel),
        };
        match self.jobs.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.shared.unregister_if_current(id, &cancel);
                Err(MediaError::QueueFull)
            }
            Err(TrySendError::Disconnected(_)) => {
                self.shared.unregister_if_current(id, &cancel);
                Err(MediaError::Closed)
            }
        }
    }

    /// Enqueue a prepared [`ImageRequest`]; alias of [`Self::enqueue_image`].
    pub fn enqueue_request(&self, request: ImageRequest) -> Result<(), MediaError> {
        self.enqueue_image(request)
    }

    /// Cancel an outstanding request.
    ///
    /// Returns `true` when the request was still outstanding. In that case no
    /// [`MediaEvent`] is emitted for the id: a result that arrives after the
    /// cancellation is dropped. A request that already produced an event
    /// returns `false`.
    pub fn cancel(&self, id: impl Into<RequestId>) -> bool {
        self.shared.cancel(id.into())
    }

    /// Cancel every outstanding request. Returns how many were cancelled.
    pub fn cancel_all(&self) -> usize {
        self.shared.cancel_all()
    }

    /// Number of requests that are queued or currently being fetched.
    pub fn pending(&self) -> usize {
        self.shared.pending_count()
    }

    /// Drain one completed request, if any. Never blocks.
    pub fn try_recv(&self) -> Option<MediaEvent> {
        self.events.try_recv().ok()
    }

    /// Effective worker count after configuration clamping.
    pub fn worker_count(&self) -> usize {
        self.config.worker_count
    }

    /// Disk cache occupancy, or `None` when the cache is disabled (default).
    pub fn cache_stats(&self) -> Option<CacheStats> {
        self.cache.as_ref().map(|cache| cache.stats())
    }

    /// Whether the opt-in disk cache is enabled, disabled, or unavailable
    /// because it could not be opened.
    pub fn cache_status(&self) -> CacheStatus {
        self.cache_status
    }

    /// Remove one image from both the vault and the bounded cache.
    ///
    /// Returns whether any stored entry was removed. The shell can call this
    /// after its own decoder reports a failure so the next request refetches
    /// the URL instead of serving the same unusable bytes forever.
    pub fn invalidate_image(&self, kind: ImageKind, url: &str) -> bool {
        let key = CacheKey::for_request(kind, url);
        let vault_removed = self.vault.as_ref().is_some_and(|vault| vault.remove(&key));
        let cache_removed = self.cache.as_ref().is_some_and(|cache| cache.remove(&key));
        vault_removed || cache_removed
    }

    /// Empty the opt-in disk cache. The offline vault is untouched.
    ///
    /// Returns `Ok(false)` when the cache is disabled, `Ok(true)` when it was
    /// cleared, and [`MediaError::Io`] on a filesystem error.
    pub fn clear_cache(&self) -> Result<bool, MediaError> {
        match &self.cache {
            Some(cache) => cache.clear().map(|()| true).map_err(|_| MediaError::Io),
            None => Ok(false),
        }
    }

    /// Offline vault occupancy, or `None` when the vault is disabled (default).
    pub fn vault_stats(&self) -> Option<VaultStats> {
        self.vault.as_ref().map(|vault| vault.stats())
    }

    /// Wall-thumbnail occupancy, or `None` when thumbnails are disabled.
    pub fn thumbs_stats(&self) -> Option<ThumbStats> {
        self.thumbs.as_ref().map(|thumbs| thumbs.stats())
    }

    /// Empty the durable offline vault.
    ///
    /// Returns `Ok(false)` when the vault is disabled, `Ok(true)` when it was
    /// cleared, and [`MediaError::Io`] on a filesystem error.
    pub fn clear_vault(&self) -> Result<bool, MediaError> {
        match &self.vault {
            Some(vault) => vault.clear().map(|()| true).map_err(|_| MediaError::Io),
            None => Ok(false),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_fetcher(
        config: MediaManagerConfig,
        fetcher: Arc<dyn Fetcher>,
    ) -> Result<Self, MediaError> {
        Self::build(config, fetcher)
    }
}

impl Drop for MediaManager {
    fn drop(&mut self) {
        // Mark everything outstanding as cancelled so in-flight workers abort
        // between chunks; then the request sender drops and the workers exit.
        self.shared.cancel_all();
        // Owning the handles keeps the workers tied to the manager's lifetime;
        // dropping a handle detaches the thread, which exits on its own once
        // the closed request queue is observed. There is deliberately no join
        // here: a blocking TLS read must not stall the UI thread on shutdown.
        for worker in self.workers.drain(..) {
            drop(worker);
        }
    }
}

struct Job {
    request: ImageRequest,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<HashMap<RequestId, Arc<AtomicBool>>>,
}

impl Shared {
    fn register(&self, id: RequestId) -> Result<Arc<AtomicBool>, MediaError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut pending = self.pending.lock().expect("media pending lock poisoned");
        if pending.contains_key(&id) {
            return Err(MediaError::DuplicateRequest);
        }
        pending.insert(id, Arc::clone(&cancel));
        Ok(cancel)
    }

    fn is_current(&self, id: RequestId, cancel: &Arc<AtomicBool>) -> bool {
        self.pending
            .lock()
            .expect("media pending lock poisoned")
            .get(&id)
            .map(|current| Arc::ptr_eq(current, cancel))
            .unwrap_or(false)
    }

    fn unregister_if_current(&self, id: RequestId, cancel: &Arc<AtomicBool>) -> bool {
        let mut pending = self.pending.lock().expect("media pending lock poisoned");
        let matches = pending
            .get(&id)
            .map(|current| Arc::ptr_eq(current, cancel))
            .unwrap_or(false);
        if matches {
            pending.remove(&id);
        }
        matches
    }

    fn cancel(&self, id: RequestId) -> bool {
        let mut pending = self.pending.lock().expect("media pending lock poisoned");
        match pending.remove(&id) {
            Some(cancel) => {
                cancel.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    fn cancel_all(&self) -> usize {
        let mut pending = self.pending.lock().expect("media pending lock poisoned");
        let count = pending.len();
        for (_, cancel) in pending.drain() {
            cancel.store(true, Ordering::SeqCst);
        }
        count
    }

    fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .expect("media pending lock poisoned")
            .len()
    }
}

/// Injectable image transport. Production uses [`HttpsFetcher`]; unit tests
/// substitute a scripted fake so no test touches the network.
pub(crate) trait Fetcher: Send + Sync {
    fn fetch(
        &self,
        request: &ImageRequest,
        cancel: &AtomicBool,
        max_bytes: usize,
    ) -> Result<Vec<u8>, MediaError>;
}

struct HttpsFetcher {
    client: HttpClient,
}

impl Fetcher for HttpsFetcher {
    fn fetch(
        &self,
        request: &ImageRequest,
        cancel: &AtomicBool,
        max_bytes: usize,
    ) -> Result<Vec<u8>, MediaError> {
        self.client.fetch_bytes(&request.url, cancel, max_bytes)
    }
}

/// The optional byte stores a worker reads from and writes to.
struct Stores {
    cache: Option<Arc<DiskCache>>,
    vault: Option<Arc<MediaVault>>,
    thumbs: Option<Arc<MediaThumbs>>,
}

fn worker_loop(
    jobs: Receiver<Job>,
    events: Sender<MediaEvent>,
    shared: Arc<Shared>,
    fetcher: Arc<dyn Fetcher>,
    stores: Stores,
    max_response_bytes: usize,
) {
    while let Ok(job) = jobs.recv() {
        let id = job.request.id;
        let kind = job.request.kind;
        // Cancelled while queued, or the id was reused by a newer request:
        // the stale queue entry is dropped without touching the network.
        if !shared.is_current(id, &job.cancel) || job.cancel.load(Ordering::SeqCst) {
            shared.unregister_if_current(id, &job.cancel);
            continue;
        }
        // Keep the pool alive if a fetch or decode panics; the id is
        // unregistered and reported as a typed failure below. The shipped
        // release profile uses unwind so this also applies in release.
        let outcome = match std::panic::catch_unwind(AssertUnwindSafe(|| {
            load(&job, fetcher.as_ref(), &stores, max_response_bytes)
        })) {
            Ok(outcome) => outcome,
            Err(_) => Err(MediaError::Internal),
        };
        // Remove the id before emitting: if `cancel` won the race, the entry is
        // already gone and the late result is dropped.
        if !shared.unregister_if_current(id, &job.cancel) {
            continue;
        }
        let event = match outcome {
            Ok((payload, source)) => MediaEvent::ImageReady {
                id,
                kind,
                source,
                payload,
            },
            Err(MediaError::Cancelled) => continue,
            Err(error) => MediaEvent::ImageFailed { id, kind, error },
        };
        if events.send(event).is_err() {
            return;
        }
    }
}

fn load(
    job: &Job,
    fetcher: &dyn Fetcher,
    stores: &Stores,
    max_response_bytes: usize,
) -> Result<(ImagePayload, ImageSource), MediaError> {
    let started = std::time::Instant::now();
    // Defense in depth: the URL was validated at enqueue, but the policy is
    // cheap and the worker is the last place before a socket is opened.
    if !is_allowed_media_url(&job.request.url) {
        return Err(MediaError::UnsafeUrl);
    }
    // The cache identity is the kind and URL only: it stores the raw encoded
    // response, and the display target is applied per request below.
    let key = CacheKey::for_request(job.request.kind, &job.request.url);
    // Order: durable vault, then the bounded cache, then the network. A cache
    // hit is promoted so an image fetched before the vault existed becomes
    // permanent on its next view. Network bytes are written to the vault first;
    // the cache is only used when there is no vault, because keeping a second
    // copy of bytes the vault already owns wastes disk without a read win.
    let mut stored = None;
    let mut source = ImageSource::Network;
    if let Some(vault) = stores.vault.as_ref() {
        if let Some(bytes) = vault.get(&key) {
            if image_decode::is_recognized_image(&bytes) {
                stored = Some(bytes);
                source = ImageSource::Vault;
            } else {
                // A poisoned legacy entry must not be served forever.
                vault.remove(&key);
            }
        }
    }
    if stored.is_none() {
        if let Some(cache) = stores.cache.as_ref() {
            if let Some(bytes) = cache.get(&key) {
                if image_decode::is_recognized_image(&bytes) {
                    if let Some(vault) = stores.vault.as_ref() {
                        // Best effort: a failed promotion still serves the bytes.
                        vault.insert(&key, &bytes);
                    }
                    stored = Some(bytes);
                    source = ImageSource::DiskCache;
                } else {
                    cache.remove(&key);
                }
            }
        }
    }
    let bytes = match stored {
        Some(bytes) => bytes,
        None => {
            let bytes = fetcher.fetch(&job.request, &job.cancel, max_response_bytes)?;
            if bytes.is_empty() {
                return Err(MediaError::EmptyResponse);
            }
            // Validate before promotion: a generic Content-Type (for example
            // application/octet-stream) proves nothing about the body.
            if !image_decode::is_recognized_image(&bytes) {
                return Err(MediaError::UnsupportedType);
            }
            let saved = stores
                .vault
                .as_ref()
                .is_some_and(|vault| vault.insert(&key, &bytes));
            if !saved {
                if let Some(cache) = stores.cache.as_ref() {
                    // Best effort: a cache write failure never fails a fetch.
                    cache.insert(&key, &bytes);
                }
            }
            source = ImageSource::Network;
            bytes
        }
    };
    // Decoding is the expensive part: skip it when the request was cancelled
    // while fetching, and let the resized-or-encoded decision never fail the
    // request.
    if job.cancel.load(Ordering::SeqCst) {
        return Err(MediaError::Cancelled);
    }
    let fetched = started.elapsed();
    // A wall request gets the bounded thumbnail: first time it is decoded from
    // these source bytes and stored, after that it is a small file read. A
    // failure here keeps the source and behaves exactly as before.
    let bytes = if job.request.thumb {
        match stores
            .thumbs
            .as_ref()
            .and_then(|thumbs| thumbs.ensure(&job.request.url, &bytes))
        {
            Some(thumbnail) => thumbnail,
            None => bytes,
        }
    } else {
        bytes
    };
    let payload = image_decode::payload_for_display(bytes, job.request.target);
    if std::env::var_os("ETEREA_MEDIA_PERF").is_some() {
        eprintln!(
            "media: {:?} {:?} target={:?} fetch={:.2} ms total={:.2} ms bytes={} url={}",
            source,
            job.request.kind,
            job.request.target,
            fetched.as_secs_f64() * 1000.0,
            started.elapsed().as_secs_f64() * 1000.0,
            payload.estimated_decoded_bytes(),
            job.request.url
        );
    }
    Ok((payload, source))
}

#[cfg(test)]
mod tests {
    use super::{CacheStatus, Fetcher, MediaManager, MediaManagerConfig};
    use crate::cache::{CacheKey, DiskCache, DiskCacheConfig};
    use crate::request::{
        ImageKind, ImagePayload, ImageRequest, ImageSource, MediaEvent, RequestId,
    };
    use crate::test_support::{avif_header, png_bytes, ScratchDir};
    use crate::{MediaError, MAX_WORKERS};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    type Behavior = Box<dyn Fn(&ImageRequest) -> Result<Vec<u8>, MediaError> + Send + Sync>;

    struct FakeFetcher {
        calls: AtomicUsize,
        behavior: Behavior,
        started: Option<Sender<RequestId>>,
        release: Option<Mutex<Receiver<()>>>,
    }

    impl FakeFetcher {
        fn new(behavior: Behavior) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                behavior,
                started: None,
                release: None,
            })
        }

        fn blocking(
            behavior: Behavior,
            started: Sender<RequestId>,
            release: Receiver<()>,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                behavior,
                started: Some(started),
                release: Some(Mutex::new(release)),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Fetcher for FakeFetcher {
        fn fetch(
            &self,
            request: &ImageRequest,
            _cancel: &std::sync::atomic::AtomicBool,
            _max_bytes: usize,
        ) -> Result<Vec<u8>, MediaError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(started) = &self.started {
                let _ = started.send(request.id);
            }
            if let Some(release) = &self.release {
                release
                    .lock()
                    .expect("fake release lock")
                    .recv_timeout(Duration::from_secs(5))
                    .expect("test must release the fake fetch");
            }
            (self.behavior)(request)
        }
    }

    fn sample_png() -> Vec<u8> {
        png_bytes(8, 4, [10, 20, 30, 255])
    }

    fn echo_bytes() -> Behavior {
        Box::new(|_| Ok(sample_png()))
    }

    fn test_config() -> MediaManagerConfig {
        MediaManagerConfig {
            worker_count: 1,
            queue_bound: 8,
            event_bound: 32,
            ..MediaManagerConfig::default()
        }
    }

    fn manager_with(fetcher: Arc<FakeFetcher>, config: MediaManagerConfig) -> MediaManager {
        MediaManager::with_fetcher(config, fetcher).expect("media manager")
    }

    fn blocking_setup(behavior: Behavior) -> (Arc<FakeFetcher>, Sender<()>, Receiver<RequestId>) {
        let (release_tx, release_rx) = channel();
        let (started_tx, started_rx) = channel();
        let fetcher = FakeFetcher::blocking(behavior, started_tx, release_rx);
        (fetcher, release_tx, started_rx)
    }

    fn next_event(manager: &MediaManager) -> MediaEvent {
        manager
            .events
            .recv_timeout(Duration::from_secs(5))
            .expect("media event")
    }

    struct Ready {
        id: RequestId,
        kind: ImageKind,
        source: ImageSource,
        payload: ImagePayload,
    }

    fn expect_ready(event: MediaEvent) -> Ready {
        match event {
            MediaEvent::ImageReady {
                id,
                kind,
                source,
                payload,
            } => Ready {
                id,
                kind,
                source,
                payload,
            },
            other => panic!("expected image ready, got {other:?}"),
        }
    }

    fn encoded_bytes(payload: &ImagePayload) -> Vec<u8> {
        match payload {
            ImagePayload::Encoded { bytes, .. } => bytes.clone(),
            other => panic!("expected encoded payload, got {other:?}"),
        }
    }

    fn encoded_estimate(payload: &ImagePayload) -> u64 {
        match payload {
            ImagePayload::Encoded {
                estimated_decoded_bytes,
                ..
            } => *estimated_decoded_bytes,
            other => panic!("expected encoded payload, got {other:?}"),
        }
    }

    fn rgba_payload(payload: &ImagePayload) -> (u32, u32, Vec<u8>) {
        match payload {
            ImagePayload::Rgba {
                width,
                height,
                bytes,
            } => (*width, *height, bytes.clone()),
            other => panic!("expected decoded rgba payload, got {other:?}"),
        }
    }

    fn expect_failed(event: MediaEvent) -> (RequestId, MediaError) {
        match event {
            MediaEvent::ImageFailed { id, error, .. } => (id, error),
            other => panic!("expected image failure, got {other:?}"),
        }
    }

    #[test]
    fn fetches_image_bytes_and_reports_source() {
        let fetcher = FakeFetcher::new(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(
                1_u64,
                "https://pbs.twimg.com/media/a.jpg",
                ImageKind::Avatar,
            )
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.id, RequestId(1));
        assert_eq!(ready.kind, ImageKind::Avatar);
        assert_eq!(ready.source, ImageSource::Network);
        assert_eq!(encoded_bytes(&ready.payload), sample_png());
        assert_eq!(fetcher.calls(), 1);
        assert_eq!(manager.pending(), 0);
        assert_eq!(manager.try_recv(), None);
    }

    #[test]
    fn unsafe_urls_are_rejected_before_the_worker_runs() {
        let fetcher = FakeFetcher::new(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        for url in [
            "http://pbs.twimg.com/media/a.jpg",
            "https://127.0.0.1/a.jpg",
            "https://pbs.twimg.com/media/a.jpg#frag",
            "https://user:pass@pbs.twimg.com/a.jpg",
        ] {
            assert_eq!(
                manager.enqueue(1_u64, url, ImageKind::Image),
                Err(MediaError::UnsafeUrl),
                "{url}"
            );
        }
        assert_eq!(fetcher.calls(), 0);
        assert_eq!(manager.try_recv(), None);
        assert!(!manager.cancel(1_u64));
    }

    #[test]
    fn duplicate_pending_ids_are_rejected() {
        let (fetcher, release, started) = blocking_setup(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("enqueue");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(1)
        );
        assert_eq!(
            manager.enqueue(1_u64, "https://pbs.twimg.com/media/b.jpg", ImageKind::Image),
            Err(MediaError::DuplicateRequest)
        );
        release.send(()).expect("release");
        assert_eq!(expect_ready(next_event(&manager)).id, RequestId(1));
        assert_eq!(fetcher.calls(), 1);
        // The id is free again after completion and can be reused.
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/c.jpg", ImageKind::Image)
            .expect("reuse id");
        release.send(()).expect("release reused fetch");
        assert_eq!(expect_ready(next_event(&manager)).id, RequestId(1));
    }

    #[test]
    fn failures_are_reported_without_bytes() {
        let fetcher = FakeFetcher::new(Box::new(|_| Err(MediaError::HttpStatus(404))));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(
                7_u64,
                "https://pbs.twimg.com/media/missing.jpg",
                ImageKind::Image,
            )
            .expect("enqueue");
        let (id, error) = expect_failed(next_event(&manager));
        assert_eq!(id, RequestId(7));
        assert_eq!(error, MediaError::HttpStatus(404));
        assert_eq!(manager.pending(), 0);
    }

    #[test]
    fn request_queue_is_bounded_and_cancelled_queued_requests_never_fetch() {
        let (fetcher, release, started) = blocking_setup(echo_bytes());
        let config = MediaManagerConfig {
            worker_count: 1,
            queue_bound: 1,
            event_bound: 8,
            ..MediaManagerConfig::default()
        };
        let manager = manager_with(Arc::clone(&fetcher), config);
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("first request fits");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(1)
        );
        manager
            .enqueue(2_u64, "https://pbs.twimg.com/media/b.jpg", ImageKind::Image)
            .expect("second request fills the queue");
        assert_eq!(
            manager.enqueue(3_u64, "https://pbs.twimg.com/media/c.jpg", ImageKind::Image),
            Err(MediaError::QueueFull)
        );
        assert!(manager.cancel(2_u64));
        release.send(()).expect("release");
        assert_eq!(expect_ready(next_event(&manager)).id, RequestId(1));
        assert_eq!(manager.try_recv(), None);
        assert_eq!(
            fetcher.calls(),
            1,
            "cancelled queued request must not fetch"
        );
        assert_eq!(manager.pending(), 0);
    }

    #[test]
    fn cancel_drops_a_result_that_was_already_in_flight() {
        let (fetcher, release, started) = blocking_setup(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("enqueue");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(1)
        );
        assert!(manager.cancel(1_u64));
        assert!(!manager.cancel(1_u64), "already cancelled");
        // Queue a marker request; it is the only event that may surface.
        manager
            .enqueue(2_u64, "https://pbs.twimg.com/media/b.jpg", ImageKind::Image)
            .expect("enqueue marker");
        release.send(()).expect("release first");
        release.send(()).expect("release second");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.id, RequestId(2));
        assert_eq!(manager.try_recv(), None);
        assert_eq!(fetcher.calls(), 2);
    }

    #[test]
    fn reused_id_ignores_the_stale_queue_entry() {
        let (fetcher, release, started) = blocking_setup(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("enqueue a");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(1)
        );
        manager
            .enqueue(2_u64, "https://pbs.twimg.com/media/b.jpg", ImageKind::Image)
            .expect("enqueue stale b");
        assert!(manager.cancel(2_u64));
        manager
            .enqueue(2_u64, "https://pbs.twimg.com/media/c.jpg", ImageKind::Image)
            .expect("enqueue replacement c");
        release.send(()).expect("release a");
        release.send(()).expect("release c");
        let first = expect_ready(next_event(&manager));
        assert_eq!(first.id, RequestId(1));
        assert_eq!(encoded_bytes(&first.payload), sample_png());
        let second = expect_ready(next_event(&manager));
        assert_eq!(second.id, RequestId(2));
        assert_eq!(encoded_bytes(&second.payload), sample_png());
        assert_eq!(manager.try_recv(), None);
        assert_eq!(
            fetcher.calls(),
            2,
            "the stale queued request must not fetch"
        );
    }

    #[test]
    fn cancel_all_drops_everything_outstanding() {
        let (fetcher, release, started) = blocking_setup(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("enqueue a");
        manager
            .enqueue(2_u64, "https://pbs.twimg.com/media/b.jpg", ImageKind::Image)
            .expect("enqueue b");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(1)
        );
        assert_eq!(manager.cancel_all(), 2);
        assert_eq!(manager.pending(), 0);
        manager
            .enqueue(3_u64, "https://pbs.twimg.com/media/c.jpg", ImageKind::Image)
            .expect("enqueue marker");
        release.send(()).expect("release first");
        release.send(()).expect("release second");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.id, RequestId(3));
        assert_eq!(manager.try_recv(), None);
        assert_eq!(fetcher.calls(), 2, "only the marker request is fetched");
    }

    #[test]
    fn pending_tracks_queued_and_in_flight_requests() {
        let (fetcher, release, started) = blocking_setup(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        assert_eq!(manager.pending(), 0);
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("enqueue a");
        manager
            .enqueue(2_u64, "https://pbs.twimg.com/media/b.jpg", ImageKind::Image)
            .expect("enqueue b");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(1)
        );
        assert_eq!(manager.pending(), 2);
        assert!(manager.cancel(1_u64));
        assert_eq!(manager.pending(), 1);
        assert!(manager.cancel(2_u64));
        assert_eq!(manager.pending(), 0);
        release.send(()).expect("release");
    }

    #[test]
    fn cache_hit_skips_the_network() {
        let scratch = ScratchDir::new("manager-cache-hit");
        let url = "https://pbs.twimg.com/media/cached.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let disk = DiskCache::open(DiskCacheConfig::new(scratch.path())).expect("open cache");
        assert!(disk.insert(&key, &image));
        drop(disk);

        let fetcher = FakeFetcher::new(Box::new(|_| Err(MediaError::Connection)));
        let config = test_config().with_cache(DiskCacheConfig::new(scratch.path()));
        let manager = manager_with(Arc::clone(&fetcher), config);
        assert_eq!(manager.cache_status(), CacheStatus::Ready);
        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::DiskCache);
        assert_eq!(encoded_bytes(&ready.payload), image);
        assert_eq!(fetcher.calls(), 0);
    }

    #[test]
    fn unsupported_content_type_failures_are_typed_and_never_cached() {
        let scratch = ScratchDir::new("manager-mime-reject");
        let url = "https://pbs.twimg.com/media/not-an-image.jpg";
        // The real HttpsFetcher returns UnsupportedType from the response
        // Content-Type gate in http.rs before it reads the body; the manager
        // contract under test is "typed failure, no cache write, no poisoning".
        let fetcher = FakeFetcher::new(Box::new(|_| Err(MediaError::UnsupportedType)));
        let config = test_config().with_cache(DiskCacheConfig::new(scratch.path()));
        let manager = manager_with(Arc::clone(&fetcher), config);

        manager
            .enqueue(11_u64, url, ImageKind::Image)
            .expect("enqueue");
        let (id, error) = expect_failed(next_event(&manager));
        assert_eq!(id, RequestId(11));
        assert_eq!(error, MediaError::UnsupportedType);
        assert_eq!(
            manager.cache_stats().expect("cache stats").entries,
            0,
            "a rejected content type must not be cached"
        );

        // A second request must go back to the network: the failure did not
        // create a cache entry that would be served without re-validation.
        manager
            .enqueue(12_u64, url, ImageKind::Image)
            .expect("retry enqueue");
        let (id, error) = expect_failed(next_event(&manager));
        assert_eq!(id, RequestId(12));
        assert_eq!(error, MediaError::UnsupportedType);
        assert_eq!(fetcher.calls(), 2);
        assert_eq!(manager.cache_stats().expect("cache stats").entries, 0);
    }

    #[test]
    fn fetches_populate_the_cache_and_clear_empties_it() {
        let scratch = ScratchDir::new("manager-cache-write");
        let url = "https://pbs.twimg.com/media/written.jpg";
        let image = sample_png();
        let fetched = image.clone();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(fetched.clone())));
        let config = test_config().with_cache(DiskCacheConfig::new(scratch.path()));
        let manager = manager_with(Arc::clone(&fetcher), config);

        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        assert_eq!(encoded_bytes(&ready.payload), image);
        let stats = manager.cache_stats().expect("cache stats");
        assert_eq!(stats.entries, 1);
        assert!(stats.bytes > 0);

        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("reuse id after completion");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::DiskCache);
        assert_eq!(fetcher.calls(), 1);

        assert!(manager.clear_cache().expect("clear cache"));
        let stats = manager.cache_stats().expect("cache stats");
        assert_eq!(stats.entries, 0);
        assert_eq!(stats.bytes, 0);

        manager
            .enqueue(2_u64, url, ImageKind::Image)
            .expect("enqueue after clear");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        assert_eq!(fetcher.calls(), 2);
    }

    #[test]
    fn cache_is_off_by_default() {
        let manager = MediaManager::new(MediaManagerConfig {
            worker_count: 1,
            ..MediaManagerConfig::default()
        })
        .expect("manager without cache");
        assert_eq!(manager.cache_stats(), None);
        assert_eq!(manager.cache_status(), CacheStatus::Disabled);
        assert_eq!(manager.clear_cache(), Ok(false));
        assert_eq!(manager.try_recv(), None);
    }

    #[test]
    fn configuration_is_clamped() {
        let manager = MediaManager::new(MediaManagerConfig {
            worker_count: 0,
            queue_bound: 0,
            event_bound: 0,
            timeout: Duration::ZERO,
            max_response_bytes: usize::MAX,
            ..MediaManagerConfig::default()
        })
        .expect("manager");
        assert_eq!(manager.worker_count(), 1);
        drop(manager);
        let manager = MediaManager::new(MediaManagerConfig {
            worker_count: 99,
            ..MediaManagerConfig::default()
        })
        .expect("manager");
        assert_eq!(manager.worker_count(), MAX_WORKERS);
    }

    #[test]
    fn a_wall_request_serves_and_stores_a_bounded_thumbnail() {
        let scratch = ScratchDir::new("thumbs");
        let thumbs_dir = scratch.path().join("thumbs");
        let source = png_bytes(1400, 700, [200, 30, 30, 255]);
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(source.clone())));
        let manager = manager_with(Arc::clone(&fetcher), test_config().with_thumbs(&thumbs_dir));
        manager
            .enqueue_image(
                ImageRequest::new(
                    3_u64,
                    "https://pbs.twimg.com/media/thumbs.jpg",
                    ImageKind::Image,
                )
                .with_target(96)
                .with_thumb(),
            )
            .expect("enqueue wall request");
        let ready = expect_ready(next_event(&manager));
        match ready.payload {
            ImagePayload::Rgba { width, height, .. } => {
                let ratio: f32 = 1400.0 / 700.0;
                assert_eq!(width, 96);
                assert_eq!(height, (96.0 / ratio).round() as u32);
            }
            other => panic!("expected decoded RGBA for a wall tile, got {other:?}"),
        }
        assert_eq!(manager.thumbs_stats().expect("thumbs enabled").entries, 1);
        assert_eq!(fetcher.calls(), 1);
    }

    #[test]
    fn debug_output_does_not_dump_image_bytes() {
        let image = sample_png();
        let expected_len = image.len();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(image.clone())));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(1_u64, "https://pbs.twimg.com/media/a.jpg", ImageKind::Image)
            .expect("enqueue");
        let event = next_event(&manager);
        let text = format!("{event:?}");
        assert!(text.contains(&format!("bytes_len: {expected_len}")));
        let manager_text = format!("{manager:?}");
        assert!(manager_text.contains("worker_count"));
    }
    #[test]
    fn empty_bodies_are_failures_not_images() {
        let fetcher = FakeFetcher::new(Box::new(|_| Ok(Vec::new())));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(
                4_u64,
                "https://pbs.twimg.com/media/empty.jpg",
                ImageKind::Image,
            )
            .expect("enqueue");
        let (id, error) = expect_failed(next_event(&manager));
        assert_eq!(id, RequestId(4));
        assert_eq!(error, MediaError::EmptyResponse);
        assert_eq!(manager.pending(), 0);
    }

    #[test]
    fn worker_decodes_static_images_at_the_requested_target() {
        let source = png_bytes(8, 4, [10, 20, 30, 200]);
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(source.clone())));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue_image(
                ImageRequest::new(
                    5_u64,
                    "https://pbs.twimg.com/media/sized.png",
                    ImageKind::Image,
                )
                .with_target(4),
            )
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        let (width, height, bytes) = rgba_payload(&ready.payload);
        assert_eq!((width, height), (4, 2));
        assert_eq!(bytes.len(), 4 * 2 * 4);
    }

    #[test]
    fn worker_keeps_encoded_bytes_without_a_target() {
        let source = png_bytes(8, 4, [0, 0, 0, 255]);
        let expected = source.clone();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(source.clone())));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(
                6_u64,
                "https://pbs.twimg.com/media/original.png",
                ImageKind::Poster,
            )
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert!(ready.payload.is_encoded());
        assert_eq!(encoded_bytes(&ready.payload), expected);
        assert_eq!(encoded_estimate(&ready.payload), 8 * 4 * 4);
    }

    #[test]
    fn the_cache_identity_ignores_the_display_target() {
        let scratch = ScratchDir::new("manager-cache-target");
        let url = "https://pbs.twimg.com/media/targeted.png";
        let source = png_bytes(8, 4, [0, 0, 0, 255]);
        let source_len = source.len();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(source.clone())));
        let config = test_config().with_cache(DiskCacheConfig::new(scratch.path()));
        let manager = manager_with(Arc::clone(&fetcher), config);

        manager
            .enqueue_image(ImageRequest::new(1_u64, url, ImageKind::Image).with_target(4))
            .expect("enqueue resized");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(rgba_payload(&ready.payload).0, 4);

        manager
            .enqueue_image(ImageRequest::new(2_u64, url, ImageKind::Image))
            .expect("enqueue original");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::DiskCache);
        assert_eq!(encoded_bytes(&ready.payload).len(), source_len);
        assert_eq!(fetcher.calls(), 1, "both targets reuse one raw cache entry");
    }

    #[test]
    fn cancelled_target_request_never_emits_a_payload() {
        let source = png_bytes(8, 4, [0, 0, 0, 255]);
        let (fetcher, release, started) = blocking_setup(Box::new(move |_| Ok(source.clone())));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue_image(
                ImageRequest::new(
                    7_u64,
                    "https://pbs.twimg.com/media/cancel.png",
                    ImageKind::Image,
                )
                .with_target(4),
            )
            .expect("enqueue");
        assert_eq!(
            started.recv_timeout(Duration::from_secs(5)).unwrap(),
            RequestId(7)
        );
        assert!(manager.cancel(7_u64));
        release.send(()).expect("release cancelled fetch");
        assert_eq!(
            manager.try_recv(),
            None,
            "a cancelled request must not emit a decoded payload"
        );
        assert_eq!(manager.pending(), 0);
    }

    #[test]
    fn manager_and_events_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<MediaManager>();
        assert_send_sync::<MediaEvent>();
        assert_send_sync::<Arc<MediaManager>>();
    }

    #[test]
    fn a_vault_hit_never_touches_the_network() {
        let scratch = ScratchDir::new("vault-hit");
        let vault_dir = scratch.path().join("vault");
        let url = "https://pbs.twimg.com/media/vaulted.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let vault = crate::MediaVault::open(&vault_dir).expect("vault");
        assert!(vault.insert(&key, &image));
        drop(vault);

        let fetcher = FakeFetcher::new(echo_bytes());
        let manager = manager_with(Arc::clone(&fetcher), test_config().with_vault(vault_dir));
        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Vault);
        assert_eq!(encoded_bytes(&ready.payload), image);
        assert_eq!(fetcher.calls(), 0, "the vault must answer without a fetch");
        assert_eq!(manager.vault_stats().map(|stats| stats.entries), Some(1));
    }

    #[test]
    fn network_fetches_are_stored_in_the_vault_not_duplicated_in_the_cache() {
        let scratch = ScratchDir::new("vault-write");
        let vault_dir = scratch.path().join("vault");
        let cache_dir = scratch.path().join("cache");
        let url = "https://pbs.twimg.com/media/fresh.jpg";
        let image = sample_png();
        let fetched = image.clone();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(fetched.clone())));
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config()
                .with_cache(DiskCacheConfig::new(&cache_dir))
                .with_vault(vault_dir.clone()),
        );
        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        assert_eq!(encoded_bytes(&ready.payload), image);

        let key = CacheKey::for_request(ImageKind::Image, url);
        let reopened = crate::MediaVault::open(&vault_dir).expect("reopen vault");
        assert_eq!(reopened.get(&key).as_deref(), Some(image.as_slice()));
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir).with_max_bytes(1024 * 1024))
            .expect("cache");
        assert_eq!(cache.entry_count(), 0, "the vault owns the only copy");
    }

    #[test]
    fn a_legacy_cache_hit_is_promoted_into_the_vault() {
        let scratch = ScratchDir::new("vault-promote");
        let vault_dir = scratch.path().join("vault");
        let cache_dir = scratch.path().join("cache");
        let url = "https://pbs.twimg.com/media/legacy.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir).with_max_bytes(1024 * 1024))
            .expect("cache");
        assert!(cache.insert(&key, &image));

        let fetcher = FakeFetcher::new(echo_bytes());
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config()
                .with_cache(DiskCacheConfig::new(&cache_dir))
                .with_vault(vault_dir.clone()),
        );
        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::DiskCache);
        assert_eq!(encoded_bytes(&ready.payload), image);
        assert_eq!(fetcher.calls(), 0);

        let reopened = crate::MediaVault::open(&vault_dir).expect("reopen vault");
        assert_eq!(reopened.get(&key).as_deref(), Some(image.as_slice()));
    }

    #[test]
    fn clearing_the_cache_leaves_the_vault_intact() {
        let scratch = ScratchDir::new("vault-clear");
        let vault_dir = scratch.path().join("vault");
        let cache_dir = scratch.path().join("cache");
        let url = "https://pbs.twimg.com/media/both.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir).with_max_bytes(1024 * 1024))
            .expect("cache");
        assert!(cache.insert(&key, &image));
        let vault = crate::MediaVault::open(&vault_dir).expect("vault");
        assert!(vault.insert(&key, &image));
        drop(vault);

        let fetcher = FakeFetcher::new(echo_bytes());
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config()
                .with_cache(DiskCacheConfig::new(&cache_dir))
                .with_vault(vault_dir.clone()),
        );
        assert_eq!(manager.clear_cache(), Ok(true));
        assert_eq!(manager.vault_stats().map(|stats| stats.entries), Some(1));
        assert_eq!(manager.clear_vault(), Ok(true));
        assert_eq!(manager.vault_stats().map(|stats| stats.entries), Some(0));
    }

    #[test]
    fn octet_stream_html_and_garbage_are_rejected_before_storage() {
        let bodies: Vec<(&str, Vec<u8>)> = vec![
            (
                "html",
                b"<html><body>502 Bad Gateway</body></html>".to_vec(),
            ),
            (
                "truncated-png",
                vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
            ),
            ("jpeg-magic", b"\xff\xd8\xff\xe0not an image".to_vec()),
        ];
        for (index, (label, body)) in bodies.into_iter().enumerate() {
            let scratch = ScratchDir::new("manager-invalid-image");
            let vault_dir = scratch.path().join("vault");
            let cache_dir = scratch.path().join("cache");
            let url = format!("https://pbs.twimg.com/media/invalid-{label}.jpg");
            let fetched = body.clone();
            let fetcher = FakeFetcher::new(Box::new(move |_| Ok(fetched.clone())));
            let manager = manager_with(
                Arc::clone(&fetcher),
                test_config()
                    .with_cache(DiskCacheConfig::new(&cache_dir))
                    .with_vault(vault_dir),
            );
            manager
                .enqueue(10_u64 + index as u64, &url, ImageKind::Image)
                .expect("enqueue");
            let (_, error) = expect_failed(next_event(&manager));
            assert_eq!(error, MediaError::UnsupportedType, "{label}");
            assert_eq!(manager.vault_stats().expect("vault").entries, 0, "{label}");
            assert_eq!(manager.cache_stats().expect("cache").entries, 0, "{label}");
            assert_eq!(fetcher.calls(), 1);

            manager
                .enqueue(20_u64 + index as u64, &url, ImageKind::Image)
                .expect("retry enqueue");
            let (_, error) = expect_failed(next_event(&manager));
            assert_eq!(error, MediaError::UnsupportedType, "{label}");
            assert_eq!(
                fetcher.calls(),
                2,
                "{label}: an invalid body must not be cached"
            );
        }
    }

    #[test]
    fn poisoned_vault_or_cache_entry_is_evicted_on_read_and_refetched() {
        // Vault poisoning: a legacy/pre-fix entry with a non-image body must be
        // discarded and the URL fetched again, not served forever.
        let scratch = ScratchDir::new("manager-vault-poison");
        let vault_dir = scratch.path().join("vault");
        let url = "https://pbs.twimg.com/media/poisoned-vault.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let vault = crate::MediaVault::open(&vault_dir).expect("vault");
        assert!(vault.insert(&key, b"<html>poison</html>"));
        drop(vault);
        let fetched = image.clone();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(fetched.clone())));
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config().with_vault(vault_dir.clone()),
        );
        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        assert_eq!(encoded_bytes(&ready.payload), image);
        assert_eq!(fetcher.calls(), 1);
        let reopened = crate::MediaVault::open(&vault_dir).expect("reopen vault");
        assert_eq!(reopened.get(&key).as_deref(), Some(image.as_slice()));

        // Cache poisoning: same contract for the bounded cache.
        let scratch = ScratchDir::new("manager-cache-poison");
        let cache_dir = scratch.path().join("cache");
        let url = "https://pbs.twimg.com/media/poisoned-cache.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir).with_max_bytes(1024 * 1024))
            .expect("cache");
        assert!(cache.insert(&key, b"not an image"));
        drop(cache);
        let fetched = image.clone();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(fetched.clone())));
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config().with_cache(DiskCacheConfig::new(&cache_dir)),
        );
        manager
            .enqueue(2_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        assert_eq!(encoded_bytes(&ready.payload), image);
        assert_eq!(fetcher.calls(), 1);
    }

    #[test]
    fn unopenable_cache_is_unavailable_and_does_not_disable_the_vault() {
        let scratch = ScratchDir::new("manager-cache-unavailable");
        let blocked = scratch.path().join("blocked");
        std::fs::write(&blocked, b"a regular file blocks <blocked>/media").expect("blocker");
        let vault_dir = scratch.path().join("vault");
        let url = "https://pbs.twimg.com/media/offline.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let vault = crate::MediaVault::open(&vault_dir).expect("vault");
        assert!(vault.insert(&key, &image));
        drop(vault);
        let fetcher = FakeFetcher::new(Box::new(|_| Err(MediaError::Connection)));
        let manager = MediaManager::with_fetcher(
            test_config()
                .with_cache(DiskCacheConfig::new(&blocked))
                .with_vault(vault_dir),
            fetcher.clone(),
        )
        .expect("manager must open with the cache unavailable");
        assert_eq!(manager.cache_status(), CacheStatus::Unavailable);
        assert_eq!(manager.cache_stats(), None);
        manager
            .enqueue(1_u64, url, ImageKind::Image)
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Vault);
        assert_eq!(encoded_bytes(&ready.payload), image);
        assert_eq!(fetcher.calls(), 0, "the populated vault still serves");
    }

    #[test]
    fn avif_is_validated_stored_and_never_resized_or_thumbnailed() {
        let scratch = ScratchDir::new("manager-avif");
        let vault_dir = scratch.path().join("vault");
        let thumbs_dir = scratch.path().join("thumbs");
        let avif = avif_header(1200, 800);
        let fetched = avif.clone();
        let fetcher = FakeFetcher::new(Box::new(move |_| Ok(fetched.clone())));
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config().with_vault(vault_dir).with_thumbs(thumbs_dir),
        );
        let url = "https://pbs.twimg.com/media/picture.avif";
        manager
            .enqueue_image(
                ImageRequest::new(1_u64, url, ImageKind::Image)
                    .with_target(512)
                    .with_thumb(),
            )
            .expect("enqueue");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Network);
        assert!(ready.payload.is_encoded());
        assert_eq!(encoded_bytes(&ready.payload), avif);
        assert_eq!(encoded_estimate(&ready.payload), 1200 * 800 * 4);
        assert_eq!(manager.vault_stats().expect("vault").entries, 1);
        assert_eq!(
            manager.thumbs_stats().expect("thumbs").entries,
            0,
            "AVIF must not be falsely decoded into a JPEG thumbnail"
        );
        // A later full-size request reuses the stored AVIF.
        manager
            .enqueue(2_u64, url, ImageKind::Image)
            .expect("enqueue second");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.source, ImageSource::Vault);
        assert_eq!(encoded_estimate(&ready.payload), 1200 * 800 * 4);
        assert_eq!(fetcher.calls(), 1);
    }

    #[test]
    fn invalidate_image_removes_vault_and_cache_entries() {
        let scratch = ScratchDir::new("manager-invalidate");
        let vault_dir = scratch.path().join("vault");
        let cache_dir = scratch.path().join("cache");
        let url = "https://pbs.twimg.com/media/invalidate.jpg";
        let key = CacheKey::for_request(ImageKind::Image, url);
        let image = sample_png();
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir).with_max_bytes(1024 * 1024))
            .expect("cache");
        assert!(cache.insert(&key, &image));
        drop(cache);
        let vault = crate::MediaVault::open(&vault_dir).expect("vault");
        assert!(vault.insert(&key, &image));
        drop(vault);
        let fetcher = FakeFetcher::new(echo_bytes());
        let manager = manager_with(
            Arc::clone(&fetcher),
            test_config()
                .with_cache(DiskCacheConfig::new(&cache_dir))
                .with_vault(vault_dir),
        );
        assert!(manager.invalidate_image(ImageKind::Image, url));
        assert!(!manager.invalidate_image(ImageKind::Image, url));
        assert_eq!(manager.vault_stats().expect("vault").entries, 0);
        assert_eq!(manager.cache_stats().expect("cache").entries, 0);
    }

    #[test]
    fn worker_panic_is_reported_and_the_pending_id_is_cleaned_up() {
        let fetcher = FakeFetcher::new(Box::new(|request| {
            if request.id == RequestId(1) {
                panic!("simulated media worker panic");
            }
            Ok(sample_png())
        }));
        let manager = manager_with(Arc::clone(&fetcher), test_config());
        manager
            .enqueue(
                1_u64,
                "https://pbs.twimg.com/media/panic.jpg",
                ImageKind::Image,
            )
            .expect("enqueue panicking request");
        let (id, error) = expect_failed(next_event(&manager));
        assert_eq!(id, RequestId(1));
        assert_eq!(error, MediaError::Internal);
        assert_eq!(manager.pending(), 0, "pending id must be removed");

        // In unwind builds the worker loop survives and serves later jobs.
        manager
            .enqueue(
                2_u64,
                "https://pbs.twimg.com/media/after-panic.jpg",
                ImageKind::Image,
            )
            .expect("enqueue after panic");
        let ready = expect_ready(next_event(&manager));
        assert_eq!(ready.id, RequestId(2));
        assert_eq!(encoded_bytes(&ready.payload), sample_png());
    }
}
