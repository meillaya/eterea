//! Background database actor for the desktop shell.
//!
//! One dedicated thread owns [`AppServices`] and answers typed [`Request`]s on
//! a crossbeam channel. The shell holds a cheap, cloneable [`StoreHandle`] and
//! never touches SQLite from the UI thread or a Rune script thread.
//!
//! Every request carries a caller-visible [`RequestId`] and every response
//! repeats it. The UI keeps the id of the newest request per screen; responses
//! whose id differs are stale and can be dropped. That keeps out-of-order or
//! superseded work from overwriting fresher state without blocking.
//!
//! There is no Rune dependency here on purpose: the actor is a plain Rust API
//! that any shell (Rune today, tests tomorrow) can wrap.

use crate::types::{
    AuthorSummary, BookmarkPage, BookmarkQuery, BookmarkSelection, BookmarkStats, BulkResult,
    CalendarData, CalendarRequest, CalendarYearData, CalendarYearRequest, DirectoryPageRequest,
    ExportRequest, ExportSummary, FilterSpec, GalleryOrder, GallerySnapshot, GraphData,
    GraphRequest, HistoryDetail, HistoryListRequest, HistoryPage, ImportBatchPreview,
    ImportBatchSummary, ImportPreview, ImportProgress, PaginatedResponse, SavedSearch, TagColor,
    TagMutation, TopicSummary, TrashRestoreOutcome, UndoResult,
};
use crate::AppServices;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender, TryRecvError, TrySendError};
use eterea_core::{BackupInfo, Bookmark, IntegrityReport, RestoreSummary};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Caller-chosen identity for one request. Monotonic per [`StoreHandle`].
pub type RequestId = u64;

/// Most ordinary commands allowed to wait for the actor at once.
///
/// Feed and semantic-feed queries do not consume queue slots: they wait in a
/// one-slot latest-wins mailbox instead, so typing or key repeat cannot grow
/// the queue. Other commands use this bounded queue as backpressure.
pub const MAX_PENDING_COMMANDS: usize = 1024;

/// An error surfaced to the shell as data rather than a panic.
///
/// Every service error becomes a [`StoreError`] in the matching response. A
/// dispatch panic is also contained as a typed [`StoreError`] response and the
/// actor stops with a detectable terminal state; see [`StoreHandle::is_stopped`].
/// The shipped release profile uses unwind so this containment applies there
/// too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError {
    pub message: String,
}

impl StoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StoreError {}

impl From<anyhow::Error> for StoreError {
    fn from(error: anyhow::Error) -> Self {
        Self::new(format!("{error:#}"))
    }
}

/// One unit of work the actor can perform.
///
/// `Shutdown` asks the actor thread to stop after the requests queued before
/// it; it has no response.
#[derive(Debug, Clone)]
pub enum Command {
    Feed(BookmarkQuery),
    /// Same as [`Command::Feed`], but the text query is ranked by the semantic
    /// index as well as FTS5. Only compiled with the `semantic` feature.
    #[cfg(feature = "semantic")]
    SemanticFeed(BookmarkQuery),
    Detail(String),
    Thread(String),
    ToggleFavorite(String),
    DeleteBookmark(String),
    Stats,
    AuthorIndex,
    TopicIndex,
    Graph(GraphRequest),
    Calendar(CalendarRequest),
    CalendarYear(CalendarYearRequest),
    BackupNow,
    BackupList,
    IntegrityCheck,
    RestoreBackup(PathBuf),
    RestoreDeleted,
    TrashCount,
    TrashList {
        offset: usize,
        limit: usize,
    },
    RestoreTrash(i64),
    EmptyTrash,
    ImportPreviewFile(PathBuf),
    ImportFile(PathBuf),
    ImportPreviewContent {
        filename: String,
        content: String,
    },
    ImportContent {
        filename: String,
        content: String,
    },
    // --- schema-v2 commands -------------------------------------------------
    SetTags {
        bookmark_id: String,
        tags: Vec<String>,
    },
    SetNote {
        bookmark_id: String,
        note: Option<String>,
    },
    RenameTag {
        from: String,
        to: String,
    },
    ListSavedSearches,
    SaveSearch {
        name: String,
        spec: FilterSpec,
    },
    DeleteSavedSearch(String),
    PruneTags,
    UnusedTagCount,
    SyncHashtags,
    SuggestedTags(String),
    TagSuggestions {
        prefix: String,
        limit: usize,
    },
    ResetTagColor(String),
    BulkTag {
        selection: BookmarkSelection,
        mutation: TagMutation,
    },
    BulkDelete {
        selection: BookmarkSelection,
    },
    BulkSetRead {
        selection: BookmarkSelection,
        read: bool,
    },
    SetRead {
        bookmark_id: String,
        read: bool,
    },
    PreviewFiles(Vec<PathBuf>),
    /// Import the listed files. `progress` receives ticks while the actor
    /// works; `cancel` asks the parse/write pass to stop cooperatively.
    ImportFiles {
        paths: Vec<PathBuf>,
        progress: Option<Sender<ImportProgress>>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    },
    AuthorPage(DirectoryPageRequest),
    TopicPage(DirectoryPageRequest),
    Gallery(GalleryOrder),
    /// Image-only ranking for the wall's filter bar. Only compiled with the
    /// `semantic` feature, like the model it needs.
    #[cfg(feature = "semantic")]
    ImageFilter {
        text: String,
        limit: usize,
    },
    HistoryList(HistoryListRequest),
    HistoryDetail(i64),
    UndoLatest,
    Export(ExportRequest),
    TagColors,
    SetTagColor {
        tag: String,
        color: String,
    },
    Shutdown,
    /// Test-only: block the actor until released so queue/coalescing tests can
    /// observe what waits behind it.
    #[cfg(test)]
    BlockForTest {
        entered: Sender<()>,
        release: Receiver<()>,
    },
    /// Test-only: panic inside dispatch to exercise containment.
    #[cfg(test)]
    PanicForTest,
}

/// A command plus the id the matching response will repeat.
#[derive(Debug, Clone)]
pub struct Request {
    pub id: RequestId,
    pub command: Command,
}

impl Request {
    pub fn new(id: RequestId, command: Command) -> Self {
        Self { id, command }
    }
}

/// Actor answer. Each variant repeats the originating [`RequestId`].
#[derive(Debug, PartialEq)]
pub enum Response {
    Feed {
        id: RequestId,
        result: Result<BookmarkPage, StoreError>,
    },
    Detail {
        id: RequestId,
        result: Box<Result<Option<Bookmark>, StoreError>>,
    },
    Thread {
        id: RequestId,
        result: Result<Vec<Bookmark>, StoreError>,
    },
    ToggleFavorite {
        id: RequestId,
        result: Result<bool, StoreError>,
    },
    DeleteBookmark {
        id: RequestId,
        result: Result<bool, StoreError>,
    },
    Stats {
        id: RequestId,
        result: Result<BookmarkStats, StoreError>,
    },
    AuthorIndex {
        id: RequestId,
        result: Result<Vec<AuthorSummary>, StoreError>,
    },
    TopicIndex {
        id: RequestId,
        result: Result<Vec<TopicSummary>, StoreError>,
    },
    Graph {
        id: RequestId,
        result: Result<GraphData, StoreError>,
    },
    Calendar {
        id: RequestId,
        result: Result<CalendarData, StoreError>,
    },
    CalendarYear {
        id: RequestId,
        result: Result<CalendarYearData, StoreError>,
    },
    BackupNow {
        id: RequestId,
        result: Result<BackupInfo, StoreError>,
    },
    BackupList {
        id: RequestId,
        result: Result<Vec<BackupInfo>, StoreError>,
    },
    IntegrityCheck {
        id: RequestId,
        result: Result<IntegrityReport, StoreError>,
    },
    RestoreBackup {
        id: RequestId,
        result: Result<RestoreSummary, StoreError>,
    },
    RestoreDeleted {
        id: RequestId,
        result: Result<TrashRestoreOutcome, StoreError>,
    },
    TrashCount {
        id: RequestId,
        result: Result<i64, StoreError>,
    },
    TrashList {
        id: RequestId,
        result: Result<(Vec<eterea_core::storage::TrashEntry>, i64), StoreError>,
    },
    RestoreTrash {
        id: RequestId,
        result: Result<TrashRestoreOutcome, StoreError>,
    },
    EmptyTrash {
        id: RequestId,
        result: Result<usize, StoreError>,
    },
    ImportPreview {
        id: RequestId,
        result: Result<ImportPreview, StoreError>,
    },
    Import {
        id: RequestId,
        result: Result<usize, StoreError>,
    },
    SetTags {
        id: RequestId,
        result: Result<BulkResult, StoreError>,
    },
    SetNote {
        id: RequestId,
        result: Result<BulkResult, StoreError>,
    },
    RenameTag {
        id: RequestId,
        result: Result<eterea_core::TagRenameReport, StoreError>,
    },
    SavedSearches {
        id: RequestId,
        result: Result<Vec<SavedSearch>, StoreError>,
    },
    PruneTags {
        id: RequestId,
        result: Result<usize, StoreError>,
    },
    UnusedTagCount {
        id: RequestId,
        result: Result<usize, StoreError>,
    },
    SyncHashtags {
        id: RequestId,
        result: Result<eterea_core::HashtagBridgeReport, StoreError>,
    },
    SuggestedTags {
        id: RequestId,
        result: Result<crate::types::SuggestedTags, StoreError>,
    },
    TagSuggestions {
        id: RequestId,
        result: Result<Vec<eterea_core::TagSuggestion>, StoreError>,
    },
    ResetTagColor {
        id: RequestId,
        result: Result<bool, StoreError>,
    },
    BulkTag {
        id: RequestId,
        result: Result<BulkResult, StoreError>,
    },
    BulkDelete {
        id: RequestId,
        result: Result<BulkResult, StoreError>,
    },
    BulkSetRead {
        id: RequestId,
        result: Result<BulkResult, StoreError>,
    },
    SetRead {
        id: RequestId,
        result: Result<BulkResult, StoreError>,
    },
    PreviewFiles {
        id: RequestId,
        result: Result<ImportBatchPreview, StoreError>,
    },
    ImportFiles {
        id: RequestId,
        result: Result<ImportBatchSummary, StoreError>,
    },
    AuthorPage {
        id: RequestId,
        result: Result<PaginatedResponse<AuthorSummary>, StoreError>,
    },
    TopicPage {
        id: RequestId,
        result: Result<PaginatedResponse<TopicSummary>, StoreError>,
    },
    Gallery {
        id: RequestId,
        result: Result<GallerySnapshot, StoreError>,
    },
    /// Media ids whose pictures matched the wall filter, best first.
    #[cfg(feature = "semantic")]
    ImageFilter {
        id: RequestId,
        result: Result<Vec<i64>, StoreError>,
    },
    HistoryList {
        id: RequestId,
        result: Result<HistoryPage, StoreError>,
    },
    HistoryDetail {
        id: RequestId,
        result: Box<Result<Option<HistoryDetail>, StoreError>>,
    },
    UndoLatest {
        id: RequestId,
        result: Result<UndoResult, StoreError>,
    },
    Export {
        id: RequestId,
        result: Result<ExportSummary, StoreError>,
    },
    TagColors {
        id: RequestId,
        result: Result<Vec<TagColor>, StoreError>,
    },
    SetTagColor {
        id: RequestId,
        result: Result<TagColor, StoreError>,
    },
    /// Test-only acknowledgement for a blocking test command.
    #[cfg(test)]
    TestAck { id: RequestId },
    /// Test-only response for the deliberate dispatch panic.
    #[cfg(test)]
    PanicForTest {
        id: RequestId,
        result: Result<(), StoreError>,
    },
}

impl Response {
    /// The request this response answers. Compare it with the newest issued
    /// id to detect stale UI work.
    pub fn request_id(&self) -> RequestId {
        match self {
            Self::Feed { id, .. }
            | Self::Detail { id, .. }
            | Self::Thread { id, .. }
            | Self::ToggleFavorite { id, .. }
            | Self::DeleteBookmark { id, .. }
            | Self::Stats { id, .. }
            | Self::AuthorIndex { id, .. }
            | Self::TopicIndex { id, .. }
            | Self::Graph { id, .. }
            | Self::Calendar { id, .. }
            | Self::CalendarYear { id, .. }
            | Self::BackupNow { id, .. }
            | Self::BackupList { id, .. }
            | Self::IntegrityCheck { id, .. }
            | Self::RestoreBackup { id, .. }
            | Self::RestoreDeleted { id, .. }
            | Self::TrashCount { id, .. }
            | Self::TrashList { id, .. }
            | Self::RestoreTrash { id, .. }
            | Self::EmptyTrash { id, .. }
            | Self::ImportPreview { id, .. }
            | Self::Import { id, .. }
            | Self::SetTags { id, .. }
            | Self::SetNote { id, .. }
            | Self::RenameTag { id, .. }
            | Self::SavedSearches { id, .. }
            | Self::PruneTags { id, .. }
            | Self::UnusedTagCount { id, .. }
            | Self::SyncHashtags { id, .. }
            | Self::SuggestedTags { id, .. }
            | Self::TagSuggestions { id, .. }
            | Self::ResetTagColor { id, .. }
            | Self::BulkTag { id, .. }
            | Self::BulkDelete { id, .. }
            | Self::BulkSetRead { id, .. }
            | Self::SetRead { id, .. }
            | Self::PreviewFiles { id, .. }
            | Self::ImportFiles { id, .. }
            | Self::AuthorPage { id, .. }
            | Self::TopicPage { id, .. }
            | Self::Gallery { id, .. }
            | Self::HistoryList { id, .. }
            | Self::HistoryDetail { id, .. }
            | Self::UndoLatest { id, .. }
            | Self::Export { id, .. }
            | Self::TagColors { id, .. }
            | Self::SetTagColor { id, .. } => *id,
            #[cfg(feature = "semantic")]
            Self::ImageFilter { id, .. } => *id,
            #[cfg(test)]
            Self::TestAck { id } => *id,
            #[cfg(test)]
            Self::PanicForTest { id, .. } => *id,
        }
    }
}

/// What a non-blocking receive found.
///
/// [`StoreHandle::try_recv`] keeps its `Option` signature for existing
/// callers; this richer result distinguishes "nothing yet" from "the actor has
/// stopped and the response channel is disconnected".
#[derive(Debug, PartialEq)]
pub enum StoreRecv {
    Response(Response),
    Empty,
    Disconnected,
}

/// Cheap handle to the background store.
///
/// Clones share the same actor, request-id counter, cancel flag and **one**
/// response stream: the receiver lives behind the shared inner state rather
/// than being cloned, so a response is consumed exactly once by whichever
/// clone polls it and no clone owns a private partial stream. Use clones to
/// issue requests and keep a single owner (for example the desktop `State`) to
/// drain responses; if two owners poll independently, whichever takes a
/// response handles it.
///
/// Feed and semantic-feed queries coalesce latest-wins in a one-slot mailbox:
/// a superseded pending query is dropped and never answered (its id is stale
/// by design), and the newest query's id gets the response. Other commands go
/// onto a bounded queue ([`MAX_PENDING_COMMANDS`]) and block only if the actor
/// falls that far behind; `try_send` reports a full queue instead of blocking.
///
/// [`StoreHandle::close`] (and dropping the last handle) drains already-queued
/// work, joins the actor thread and drops the SQLite connection, which rolls
/// back any uncommitted transaction. A dispatch panic is contained as a typed
/// error response followed by a stopped actor; see
/// [`StoreHandle::is_stopped`]. The shipped release profile uses unwind so this
/// applies there too.
pub struct StoreHandle {
    inner: Arc<StoreInner>,
}

impl Clone for StoreHandle {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl fmt::Debug for StoreHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StoreHandle")
            .field("next_request_id", &self.next_request_id())
            .field("stopped", &self.is_stopped())
            .finish_non_exhaustive()
    }
}

/// Owner-side state shared by every clone of a [`StoreHandle`].
struct StoreInner {
    requests: Sender<ActorMessage>,
    /// One receiver shared by every clone; clones never split this stream.
    responses: Receiver<Response>,
    shared: Arc<StoreShared>,
    next_request_id: AtomicU64,
    import_cancel: Arc<AtomicBool>,
    actor: Mutex<Option<JoinHandle<()>>>,
}

/// Actor-side state that both the request senders and the actor loop touch.
#[derive(Default)]
struct StoreShared {
    /// Latest pending Feed/SemanticFeed request; older pending ones are
    /// replaced without a response.
    pending_feed: Mutex<Option<Request>>,
    /// Keeps at most one FeedWake token in the bounded request channel.
    feed_wake_queued: AtomicBool,
    /// True once the actor loop has stopped for any reason.
    stopped: AtomicBool,
    /// Ensures only one Shutdown command is queued.
    shutdown_sent: AtomicBool,
}

/// Internal request-channel payload.
enum ActorMessage {
    Command(Box<Request>),
    /// A feed query is waiting in the latest-wins mailbox.
    FeedWake,
}

static OPEN_STORES: Mutex<Vec<Weak<StoreInner>>> = Mutex::new(Vec::new());

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn register_store(inner: &Arc<StoreInner>) {
    let mut stores = lock_unpoisoned(&OPEN_STORES);
    stores.retain(|weak| weak.strong_count() > 0);
    stores.push(Arc::downgrade(inner));
}

fn is_feed_command(command: &Command) -> bool {
    match command {
        Command::Feed(_) => true,
        #[cfg(feature = "semantic")]
        Command::SemanticFeed(_) => true,
        _ => false,
    }
}

fn take_pending_feed(shared: &StoreShared) -> Option<Request> {
    lock_unpoisoned(&shared.pending_feed).take()
}

/// Close and join every live store actor in this process, returning how many
/// handles were asked to stop.
///
/// The desktop close hook calls this so queued writes finish before the
/// process exits even though the store lives inside the shell's private state.
/// Idempotent: a store already closed or stopped is skipped or joined again
/// harmlessly, and a store whose last handle is gone is pruned.
pub fn close_all_stores() -> usize {
    let live: Vec<Arc<StoreInner>> = {
        let mut stores = lock_unpoisoned(&OPEN_STORES);
        let mut live = Vec::new();
        stores.retain(|weak| match weak.upgrade() {
            Some(inner) => {
                live.push(inner);
                true
            }
            None => false,
        });
        live
    };
    let closed = live.len();
    for inner in live {
        inner.close();
    }
    closed
}

impl StoreInner {
    fn issue(&self, command: Command) -> RequestId {
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        self.submit(Request { id, command });
        id
    }

    fn submit(&self, request: Request) {
        if self.shared.stopped.load(Ordering::Acquire) {
            // The actor is gone; the id is returned but the request is not
            // queued (the shell detects the stopped state instead of waiting).
            return;
        }
        if is_feed_command(&request.command) {
            self.submit_feed(request);
        } else {
            // Bounded queue: backpressure instead of unbounded growth. A dead
            // actor drops its receiver so the send returns immediately.
            let _ = self.requests.send(ActorMessage::Command(Box::new(request)));
        }
    }

    fn submit_feed(&self, request: Request) {
        {
            let mut slot = lock_unpoisoned(&self.shared.pending_feed);
            *slot = Some(request);
        }
        if !self.shared.feed_wake_queued.swap(true, Ordering::AcqRel)
            && self.requests.try_send(ActorMessage::FeedWake).is_err()
        {
            // Either the actor is gone or the queue is full (the actor is
            // busy and will check the mailbox after its current command).
            self.shared.feed_wake_queued.store(false, Ordering::Release);
        }
    }

    fn signal_shutdown(&self) {
        if self.shared.shutdown_sent.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let _ = self.requests.send(ActorMessage::Command(Box::new(Request {
            id,
            command: Command::Shutdown,
        })));
    }

    /// Queue shutdown and wait for the actor thread to drain and exit.
    ///
    /// Holding the actor mutex while joining also makes concurrent callers
    /// wait until the join has actually finished. The actor owns the only
    /// `AppServices`; when it exits its database connection is dropped, which
    /// rolls back any uncommitted SQLite transaction.
    fn close(&self) {
        self.signal_shutdown();
        let mut actor = lock_unpoisoned(&self.actor);
        if let Some(handle) = actor.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for StoreInner {
    fn drop(&mut self) {
        self.close();
    }
}

impl StoreHandle {
    /// Open the default on-disk archive and spawn the actor thread.
    pub fn open_default() -> anyhow::Result<Self> {
        Self::from_services(AppServices::open_default()?)
    }

    /// Open an archive at `path` and spawn the actor thread.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::from_services(AppServices::open(path)?)
    }

    /// Open an in-memory archive for tests and previews.
    pub fn open_memory() -> anyhow::Result<Self> {
        Self::from_services(AppServices::open_memory()?)
    }

    /// Spawn the actor thread around an already-open service layer.
    pub fn from_services(services: AppServices) -> anyhow::Result<Self> {
        let (request_sender, request_receiver) = bounded(MAX_PENDING_COMMANDS);
        let (response_sender, response_receiver) = unbounded();
        let shared = Arc::new(StoreShared::default());
        let actor_shared = Arc::clone(&shared);
        let actor = thread::Builder::new()
            .name("eterea-store".to_string())
            .spawn(move || {
                run_actor(services, request_receiver, response_sender, actor_shared);
            })
            .map_err(|error| anyhow::anyhow!("failed to spawn eterea store actor: {error}"))?;

        let inner = Arc::new(StoreInner {
            requests: request_sender,
            responses: response_receiver,
            shared,
            next_request_id: AtomicU64::new(1),
            import_cancel: Arc::new(AtomicBool::new(false)),
            actor: Mutex::new(Some(actor)),
        });
        register_store(&inner);
        Ok(Self { inner })
    }

    /// The id the next issued request will carry.
    pub fn next_request_id(&self) -> RequestId {
        self.inner.next_request_id.load(Ordering::Relaxed)
    }

    /// Queue one raw command and return its request id.
    ///
    /// Feed and semantic-feed commands coalesce latest-wins: if an earlier
    /// feed request is still waiting it is dropped without a response. Other
    /// commands wait on the bounded queue (backpressure) and are all answered
    /// unless the actor has stopped, in which case the id is returned but the
    /// request is not queued and [`StoreHandle::is_stopped`] is true.
    pub fn issue(&self, command: Command) -> RequestId {
        self.inner.issue(command)
    }

    /// Queue one raw request, reporting a closed channel or a full queue.
    ///
    /// The caller owns the [`RequestId`] here; convenience methods and
    /// [`StoreHandle::issue`] are preferred because they allocate ids.
    pub fn try_send(&self, request: Request) -> Result<(), StoreError> {
        if self.inner.shared.stopped.load(Ordering::Acquire) {
            return Err(StoreError::new("store actor is not running"));
        }
        if is_feed_command(&request.command) {
            self.inner.submit_feed(request);
            return Ok(());
        }
        self.inner
            .requests
            .try_send(ActorMessage::Command(Box::new(request)))
            .map_err(|error| match error {
                TrySendError::Full(_) => StoreError::new("store command queue is full"),
                TrySendError::Disconnected(_) => StoreError::new("store actor is not running"),
            })
    }

    pub fn feed(&self, query: BookmarkQuery) -> RequestId {
        self.issue(Command::Feed(query))
    }

    #[cfg(feature = "semantic")]
    pub fn semantic_feed(&self, query: BookmarkQuery) -> RequestId {
        self.issue(Command::SemanticFeed(query))
    }

    pub fn thread(&self, bookmark_id: impl Into<String>) -> RequestId {
        self.issue(Command::Thread(bookmark_id.into()))
    }

    pub fn detail(&self, bookmark_id: impl Into<String>) -> RequestId {
        self.issue(Command::Detail(bookmark_id.into()))
    }

    pub fn toggle_favorite(&self, bookmark_id: impl Into<String>) -> RequestId {
        self.issue(Command::ToggleFavorite(bookmark_id.into()))
    }

    pub fn delete_bookmark(&self, bookmark_id: impl Into<String>) -> RequestId {
        self.issue(Command::DeleteBookmark(bookmark_id.into()))
    }

    pub fn stats(&self) -> RequestId {
        self.issue(Command::Stats)
    }

    pub fn author_index(&self) -> RequestId {
        self.issue(Command::AuthorIndex)
    }

    pub fn topic_index(&self) -> RequestId {
        self.issue(Command::TopicIndex)
    }

    pub fn graph(&self, request: GraphRequest) -> RequestId {
        self.issue(Command::Graph(request))
    }

    pub fn calendar(&self, request: CalendarRequest) -> RequestId {
        self.issue(Command::Calendar(request))
    }

    pub fn calendar_year(&self, request: CalendarYearRequest) -> RequestId {
        self.issue(Command::CalendarYear(request))
    }

    /// Write a manual, consistent backup beside the archive.
    pub fn backup_now(&self) -> RequestId {
        self.issue(Command::BackupNow)
    }

    /// List the backup copies already on disk, newest first.
    pub fn backup_list(&self) -> RequestId {
        self.issue(Command::BackupList)
    }

    /// Run SQLite's integrity and foreign-key checks.
    pub fn integrity_check(&self) -> RequestId {
        self.issue(Command::IntegrityCheck)
    }

    /// Replace the live archive with the backup at `path`.
    pub fn restore_backup(&self, path: impl Into<PathBuf>) -> RequestId {
        self.issue(Command::RestoreBackup(path.into()))
    }

    /// Restore the newest recoverable deletion.
    pub fn restore_deleted(&self) -> RequestId {
        self.issue(Command::RestoreDeleted)
    }

    /// Count recoverable deletions.
    pub fn trash_count(&self) -> RequestId {
        self.issue(Command::TrashCount)
    }

    /// Paged listing of recoverable deletions, newest first.
    pub fn trash_list(&self, offset: usize, limit: usize) -> RequestId {
        self.issue(Command::TrashList { offset, limit })
    }

    /// Restore one trashed bookmark by trash-row id.
    pub fn restore_trash(&self, trash_id: i64) -> RequestId {
        self.issue(Command::RestoreTrash(trash_id))
    }

    /// Permanently drop every trashed bookmark.
    pub fn empty_trash(&self) -> RequestId {
        self.issue(Command::EmptyTrash)
    }

    pub fn import_preview_file(&self, path: impl Into<PathBuf>) -> RequestId {
        self.issue(Command::ImportPreviewFile(path.into()))
    }

    pub fn import_file(&self, path: impl Into<PathBuf>) -> RequestId {
        self.issue(Command::ImportFile(path.into()))
    }

    pub fn import_preview_content(
        &self,
        filename: impl Into<String>,
        content: impl Into<String>,
    ) -> RequestId {
        self.issue(Command::ImportPreviewContent {
            filename: filename.into(),
            content: content.into(),
        })
    }

    pub fn import_content(
        &self,
        filename: impl Into<String>,
        content: impl Into<String>,
    ) -> RequestId {
        self.issue(Command::ImportContent {
            filename: filename.into(),
            content: content.into(),
        })
    }

    // --- schema-v2 convenience methods ------------------------------------

    pub fn saved_searches(&self) -> RequestId {
        self.issue(Command::ListSavedSearches)
    }

    pub fn save_search(&self, name: impl Into<String>, spec: FilterSpec) -> RequestId {
        self.issue(Command::SaveSearch {
            name: name.into(),
            spec,
        })
    }

    pub fn delete_saved_search(&self, name: impl Into<String>) -> RequestId {
        self.issue(Command::DeleteSavedSearch(name.into()))
    }

    pub fn rename_tag(&self, from: impl Into<String>, to: impl Into<String>) -> RequestId {
        self.issue(Command::RenameTag {
            from: from.into(),
            to: to.into(),
        })
    }

    pub fn prune_tags(&self) -> RequestId {
        self.issue(Command::PruneTags)
    }

    pub fn unused_tag_count(&self) -> RequestId {
        self.issue(Command::UnusedTagCount)
    }

    pub fn sync_hashtags(&self) -> RequestId {
        self.issue(Command::SyncHashtags)
    }

    pub fn suggested_tags(&self, bookmark_id: impl Into<String>) -> RequestId {
        self.issue(Command::SuggestedTags(bookmark_id.into()))
    }

    pub fn tag_suggestions(&self, prefix: impl Into<String>, limit: usize) -> RequestId {
        self.issue(Command::TagSuggestions {
            prefix: prefix.into(),
            limit,
        })
    }

    pub fn reset_tag_color(&self, tag: impl Into<String>) -> RequestId {
        self.issue(Command::ResetTagColor(tag.into()))
    }

    pub fn set_note(&self, bookmark_id: impl Into<String>, note: Option<String>) -> RequestId {
        self.issue(Command::SetNote {
            bookmark_id: bookmark_id.into(),
            note,
        })
    }

    pub fn set_tags(&self, bookmark_id: impl Into<String>, tags: Vec<String>) -> RequestId {
        self.issue(Command::SetTags {
            bookmark_id: bookmark_id.into(),
            tags,
        })
    }

    pub fn bulk_tag(&self, selection: BookmarkSelection, mutation: TagMutation) -> RequestId {
        self.issue(Command::BulkTag {
            selection,
            mutation,
        })
    }

    pub fn bulk_delete(&self, selection: BookmarkSelection) -> RequestId {
        self.issue(Command::BulkDelete { selection })
    }

    pub fn bulk_set_read(&self, selection: BookmarkSelection, read: bool) -> RequestId {
        self.issue(Command::BulkSetRead { selection, read })
    }

    pub fn set_read(&self, bookmark_id: impl Into<String>, read: bool) -> RequestId {
        self.issue(Command::SetRead {
            bookmark_id: bookmark_id.into(),
            read,
        })
    }

    pub fn preview_files(&self, paths: Vec<PathBuf>) -> RequestId {
        self.issue(Command::PreviewFiles(paths))
    }

    pub fn import_files(&self, paths: Vec<PathBuf>) -> RequestId {
        self.import_files_with_progress(paths).0
    }

    /// Import files while receiving progress ticks from the actor thread.
    pub fn import_files_with_progress(
        &self,
        paths: Vec<PathBuf>,
    ) -> (RequestId, Receiver<ImportProgress>) {
        let (sender, receiver) = unbounded();
        self.inner.import_cancel.store(false, Ordering::Relaxed);
        let id = self.issue(Command::ImportFiles {
            paths,
            progress: Some(sender),
            cancel: Arc::clone(&self.inner.import_cancel),
        });
        (id, receiver)
    }

    /// Ask a running import to stop before the write. Safe when none runs.
    pub fn cancel_import(&self) {
        self.inner.import_cancel.store(true, Ordering::Relaxed);
    }

    pub fn author_page(&self, request: DirectoryPageRequest) -> RequestId {
        self.issue(Command::AuthorPage(request))
    }

    pub fn topic_page(&self, request: DirectoryPageRequest) -> RequestId {
        self.issue(Command::TopicPage(request))
    }

    pub fn gallery(&self, order: GalleryOrder) -> RequestId {
        self.issue(Command::Gallery(order))
    }

    /// Rank posts by their images for the wall filter (semantic builds).
    #[cfg(feature = "semantic")]
    pub fn image_filter(&self, text: impl Into<String>, limit: usize) -> RequestId {
        self.issue(Command::ImageFilter {
            text: text.into(),
            limit,
        })
    }

    pub fn history_list(&self, request: HistoryListRequest) -> RequestId {
        self.issue(Command::HistoryList(request))
    }

    pub fn history_detail(&self, event_id: i64) -> RequestId {
        self.issue(Command::HistoryDetail(event_id))
    }

    pub fn undo_latest(&self) -> RequestId {
        self.issue(Command::UndoLatest)
    }

    pub fn export(&self, request: ExportRequest) -> RequestId {
        self.issue(Command::Export(request))
    }

    pub fn tag_colors(&self) -> RequestId {
        self.issue(Command::TagColors)
    }

    pub fn set_tag_color(&self, tag: impl Into<String>, color: impl Into<String>) -> RequestId {
        self.issue(Command::SetTagColor {
            tag: tag.into(),
            color: color.into(),
        })
    }

    /// Stop the actor after draining earlier queued requests, then wait for
    /// its thread to exit.
    ///
    /// Equivalent to [`StoreHandle::close`]; it never leaves the actor detached
    /// and fire-and-forget.
    pub fn shutdown(&self) {
        self.inner.close();
    }

    /// Drain already-queued work, stop the actor and join its thread.
    ///
    /// Idempotent and safe from any clone. Earlier queued requests are
    /// answered before shutdown; pending feed commands issued before the close
    /// run first too. The last handle's drop calls this automatically. The
    /// actor's SQLite connection is dropped on exit, rolling back any open
    /// transaction.
    pub fn close(&self) {
        self.inner.close();
    }

    /// Alias for [`StoreHandle::close`] for callers that spell out the join.
    pub fn shutdown_and_join(&self) {
        self.inner.close();
    }

    /// Whether the actor loop has stopped (normal shutdown, closed channel or
    /// a contained panic). A stopped store still hands out request ids, but
    /// new requests are not queued and will never be answered.
    pub fn is_stopped(&self) -> bool {
        self.inner.shared.stopped.load(Ordering::Acquire)
    }

    /// Non-blocking poll that keeps "nothing yet" distinct from "actor gone".
    pub fn try_recv_event(&self) -> StoreRecv {
        match self.inner.responses.try_recv() {
            Ok(response) => StoreRecv::Response(response),
            Err(TryRecvError::Empty) => StoreRecv::Empty,
            Err(TryRecvError::Disconnected) => StoreRecv::Disconnected,
        }
    }

    /// Non-blocking poll for one finished response.
    pub fn try_recv(&self) -> Option<Response> {
        match self.try_recv_event() {
            StoreRecv::Response(response) => Some(response),
            StoreRecv::Empty | StoreRecv::Disconnected => None,
        }
    }

    /// Wait up to `timeout` for one finished response.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Response> {
        self.inner.responses.recv_timeout(timeout).ok()
    }

    /// Drain every finished response without blocking.
    pub fn drain(&self) -> Vec<Response> {
        let mut responses = Vec::new();
        while let StoreRecv::Response(response) = self.try_recv_event() {
            responses.push(response);
        }
        responses
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Answer every request already accepted before a panic with the same typed
/// error without touching the possibly poisoned service/database state.
fn reject_pending(
    requests: &Receiver<ActorMessage>,
    responses: &Sender<Response>,
    shared: &StoreShared,
    error: &StoreError,
) {
    while let Ok(message) = requests.try_recv() {
        match message {
            ActorMessage::Command(request) => {
                if matches!(request.command, Command::Shutdown) {
                    break;
                }
                let _ = responses.send(error_response(request.as_ref(), error.clone()));
            }
            ActorMessage::FeedWake => {}
        }
    }
    if let Some(request) = take_pending_feed(shared) {
        let _ = responses.send(error_response(&request, error.clone()));
    }
}

fn run_actor(
    mut services: AppServices,
    requests: Receiver<ActorMessage>,
    responses: Sender<Response>,
    shared: Arc<StoreShared>,
) {
    loop {
        // Latest-wins feed mailbox first, then the bounded command queue.
        let request = if let Some(request) = take_pending_feed(&shared) {
            request
        } else {
            match requests.recv() {
                Ok(ActorMessage::FeedWake) => {
                    shared.feed_wake_queued.store(false, Ordering::Release);
                    continue;
                }
                Ok(ActorMessage::Command(request)) => *request,
                Err(_) => break,
            }
        };
        if matches!(request.command, Command::Shutdown) {
            break;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            dispatch(&mut services, &request)
        }));
        match outcome {
            Ok(response) => {
                // A vanished receiver means nobody is listening any more; the
                // request already accepted was still executed, and later
                // queued writes continue to run until shutdown so accepted
                // work is not discarded.
                let _ = responses.send(response);
            }
            Err(payload) => {
                let error = StoreError::new(format!(
                    "store actor panicked: {}",
                    panic_message(payload.as_ref())
                ));
                shared.stopped.store(true, Ordering::Release);
                let _ = responses.send(error_response(&request, error.clone()));
                reject_pending(&requests, &responses, &shared, &error);
                // Leave the loop and drop `services`: closing the SQLite
                // connection rolls back any uncommitted transaction, and no
                // further dispatch runs on the possibly poisoned state.
                break;
            }
        }
    }
    shared.stopped.store(true, Ordering::Release);
}

fn dispatch(services: &mut AppServices, request: &Request) -> Response {
    let id = request.id;
    let command = &request.command;
    match command {
        Command::Feed(query) => Response::Feed {
            id,
            result: services.query_bookmarks(query).map_err(StoreError::from),
        },
        #[cfg(feature = "semantic")]
        Command::SemanticFeed(query) => {
            let debug = std::env::var_os("ETEREA_SEARCH_DEBUG").is_some();
            if debug {
                eprintln!("store: semantic start id={id}");
            }
            let started = std::time::Instant::now();
            let result = services.semantic_page(query).map_err(StoreError::from);
            if debug {
                eprintln!(
                    "store: semantic done id={id} in {:.1} ms ok={} total={:?}",
                    started.elapsed().as_secs_f64() * 1000.0,
                    result.is_ok(),
                    result.as_ref().map(|page| page.total).ok()
                );
            }
            Response::Feed { id, result }
        }
        Command::Thread(bookmark_id) => Response::Thread {
            id,
            result: services.thread_posts(bookmark_id).map_err(StoreError::from),
        },
        Command::Detail(bookmark_id) => Response::Detail {
            id,
            result: Box::new(
                services
                    .bookmark_detail(bookmark_id)
                    .map_err(StoreError::from),
            ),
        },
        Command::ToggleFavorite(bookmark_id) => Response::ToggleFavorite {
            id,
            result: services
                .toggle_favorite(bookmark_id)
                .map_err(StoreError::from),
        },
        Command::DeleteBookmark(bookmark_id) => Response::DeleteBookmark {
            id,
            result: services
                .delete_bookmark(bookmark_id)
                .map_err(StoreError::from),
        },
        Command::Stats => Response::Stats {
            id,
            result: services.stats().map_err(StoreError::from),
        },
        Command::AuthorIndex => Response::AuthorIndex {
            id,
            result: services.author_index().map_err(StoreError::from),
        },
        Command::TopicIndex => Response::TopicIndex {
            id,
            result: services.topic_index().map_err(StoreError::from),
        },
        Command::Graph(graph_request) => Response::Graph {
            id,
            result: services.graph_data(graph_request).map_err(StoreError::from),
        },
        Command::Calendar(calendar_request) => Response::Calendar {
            id,
            result: services
                .calendar_data(calendar_request)
                .map_err(StoreError::from),
        },
        Command::CalendarYear(year_request) => Response::CalendarYear {
            id,
            result: services
                .calendar_year_data(year_request)
                .map_err(StoreError::from),
        },
        Command::BackupNow => Response::BackupNow {
            id,
            result: services.backup_now().map_err(StoreError::from),
        },
        Command::BackupList => Response::BackupList {
            id,
            result: services.backup_list().map_err(StoreError::from),
        },
        Command::IntegrityCheck => Response::IntegrityCheck {
            id,
            result: services.integrity_check().map_err(StoreError::from),
        },
        Command::RestoreBackup(path) => Response::RestoreBackup {
            id,
            result: services.restore_backup(path).map_err(StoreError::from),
        },
        Command::RestoreDeleted => Response::RestoreDeleted {
            id,
            result: services.restore_deleted().map_err(StoreError::from),
        },
        Command::TrashCount => Response::TrashCount {
            id,
            result: services.trash_count().map_err(StoreError::from),
        },
        Command::TrashList { offset, limit } => Response::TrashList {
            id,
            result: services
                .trash_list(*offset, *limit)
                .map_err(StoreError::from),
        },
        Command::RestoreTrash(trash_id) => Response::RestoreTrash {
            id,
            result: services.restore_trash(*trash_id).map_err(StoreError::from),
        },
        Command::EmptyTrash => Response::EmptyTrash {
            id,
            result: services.empty_trash().map_err(StoreError::from),
        },
        Command::ImportPreviewFile(path) => Response::ImportPreview {
            id,
            result: services.preview_import_file(path).map_err(StoreError::from),
        },
        Command::ImportFile(path) => Response::Import {
            id,
            result: services.import_file(path).map_err(StoreError::from),
        },
        Command::ImportPreviewContent { filename, content } => Response::ImportPreview {
            id,
            result: services
                .preview_import_content(filename, content)
                .map_err(StoreError::from),
        },
        Command::ImportContent { filename, content } => Response::Import {
            id,
            result: services
                .import_content(filename, content)
                .map_err(StoreError::from),
        },
        Command::SetTags { bookmark_id, tags } => Response::SetTags {
            id,
            result: services
                .set_bookmark_tags(bookmark_id, tags)
                .map_err(StoreError::from),
        },
        Command::ListSavedSearches => Response::SavedSearches {
            id,
            result: services.saved_searches().map_err(StoreError::from),
        },
        Command::SaveSearch { name, spec } => Response::SavedSearches {
            id,
            result: services
                .save_search(name, spec.clone())
                .map_err(StoreError::from),
        },
        Command::DeleteSavedSearch(name) => Response::SavedSearches {
            id,
            result: services.delete_saved_search(name).map_err(StoreError::from),
        },
        Command::RenameTag { from, to } => Response::RenameTag {
            id,
            result: services.rename_tag(from, to).map_err(StoreError::from),
        },
        Command::PruneTags => Response::PruneTags {
            id,
            result: services.prune_tags().map_err(StoreError::from),
        },
        Command::UnusedTagCount => Response::UnusedTagCount {
            id,
            result: services.unused_tag_count().map_err(StoreError::from),
        },
        Command::SyncHashtags => Response::SyncHashtags {
            id,
            result: services.sync_hashtags().map_err(StoreError::from),
        },
        Command::SuggestedTags(bookmark_id) => Response::SuggestedTags {
            id,
            result: services
                .tag_suggestions_for(bookmark_id)
                .map_err(StoreError::from),
        },
        Command::TagSuggestions { prefix, limit } => Response::TagSuggestions {
            id,
            result: services
                .tag_suggestions(prefix, *limit)
                .map_err(StoreError::from),
        },
        Command::ResetTagColor(tag) => Response::ResetTagColor {
            id,
            result: services.reset_tag_color(tag).map_err(StoreError::from),
        },
        Command::SetNote { bookmark_id, note } => {
            let set = services
                .set_bookmark_note(bookmark_id, note.as_deref())
                .map_err(StoreError::from);
            Response::SetNote {
                id,
                result: set.map(|changed| BulkResult {
                    affected: usize::from(changed),
                    ..BulkResult::default()
                }),
            }
        }
        Command::BulkTag {
            selection,
            mutation,
        } => Response::BulkTag {
            id,
            result: services
                .apply_tag_mutation(selection, mutation)
                .map_err(StoreError::from),
        },
        Command::BulkDelete { selection } => Response::BulkDelete {
            id,
            result: services.bulk_delete(selection).map_err(StoreError::from),
        },
        Command::BulkSetRead { selection, read } => Response::BulkSetRead {
            id,
            result: services
                .bulk_set_read(selection, *read)
                .map_err(StoreError::from),
        },
        Command::SetRead { bookmark_id, read } => Response::SetRead {
            id,
            result: services
                .set_read(bookmark_id, *read)
                .map_err(StoreError::from),
        },
        Command::PreviewFiles(paths) => Response::PreviewFiles {
            id,
            result: services
                .preview_import_files(paths)
                .map_err(StoreError::from),
        },
        Command::ImportFiles {
            paths,
            progress,
            cancel,
        } => Response::ImportFiles {
            id,
            result: services
                .import_files_with_progress(paths, cancel.as_ref(), |tick| {
                    if let Some(sender) = progress.as_ref() {
                        let _ = sender.send(tick);
                    }
                })
                .map_err(StoreError::from),
        },
        Command::AuthorPage(request) => Response::AuthorPage {
            id,
            result: services.author_page(request).map_err(StoreError::from),
        },
        Command::TopicPage(request) => Response::TopicPage {
            id,
            result: services.topic_page(request).map_err(StoreError::from),
        },
        Command::Gallery(order) => Response::Gallery {
            id,
            result: services.gallery(*order).map_err(StoreError::from),
        },
        #[cfg(feature = "semantic")]
        Command::ImageFilter { text, limit } => Response::ImageFilter {
            id,
            result: services
                .image_filter_ids(text, *limit)
                .map_err(StoreError::from),
        },
        Command::HistoryList(request) => Response::HistoryList {
            id,
            result: services.history_list(request).map_err(StoreError::from),
        },
        Command::HistoryDetail(event_id) => Response::HistoryDetail {
            id,
            result: Box::new(services.history_detail(*event_id).map_err(StoreError::from)),
        },
        Command::UndoLatest => Response::UndoLatest {
            id,
            result: services.undo_latest().map_err(StoreError::from),
        },
        Command::Export(request) => Response::Export {
            id,
            result: services.export(request).map_err(StoreError::from),
        },
        Command::TagColors => Response::TagColors {
            id,
            result: services.tag_colors().map_err(StoreError::from),
        },
        Command::SetTagColor { tag, color } => Response::SetTagColor {
            id,
            result: services.set_tag_color(tag, color).map_err(StoreError::from),
        },
        #[cfg(test)]
        Command::BlockForTest { entered, release } => {
            let _ = entered.send(());
            let _ = release.recv();
            Response::TestAck { id }
        }
        #[cfg(test)]
        Command::PanicForTest => panic!("intentional store actor test panic"),
        Command::Shutdown => unreachable!("shutdown is handled before dispatch"),
    }
}

/// The typed error answer for a request whose dispatch panicked (or one that
/// was already accepted when the actor stopped). It mirrors the variant that
/// [`dispatch`] would have produced for the same command.
fn error_response(request: &Request, error: StoreError) -> Response {
    let id = request.id;
    match &request.command {
        Command::Feed(_) => Response::Feed {
            id,
            result: Err(error),
        },
        #[cfg(feature = "semantic")]
        Command::SemanticFeed(_) => Response::Feed {
            id,
            result: Err(error),
        },
        Command::Detail(_) => Response::Detail {
            id,
            result: Box::new(Err(error)),
        },
        Command::Thread(_) => Response::Thread {
            id,
            result: Err(error),
        },
        Command::ToggleFavorite(_) => Response::ToggleFavorite {
            id,
            result: Err(error),
        },
        Command::DeleteBookmark(_) => Response::DeleteBookmark {
            id,
            result: Err(error),
        },
        Command::Stats => Response::Stats {
            id,
            result: Err(error),
        },
        Command::AuthorIndex => Response::AuthorIndex {
            id,
            result: Err(error),
        },
        Command::TopicIndex => Response::TopicIndex {
            id,
            result: Err(error),
        },
        Command::Graph(_) => Response::Graph {
            id,
            result: Err(error),
        },
        Command::Calendar(_) => Response::Calendar {
            id,
            result: Err(error),
        },
        Command::CalendarYear(_) => Response::CalendarYear {
            id,
            result: Err(error),
        },
        Command::BackupNow => Response::BackupNow {
            id,
            result: Err(error),
        },
        Command::BackupList => Response::BackupList {
            id,
            result: Err(error),
        },
        Command::IntegrityCheck => Response::IntegrityCheck {
            id,
            result: Err(error),
        },
        Command::RestoreBackup(_) => Response::RestoreBackup {
            id,
            result: Err(error),
        },
        Command::RestoreDeleted => Response::RestoreDeleted {
            id,
            result: Err(error),
        },
        Command::TrashCount => Response::TrashCount {
            id,
            result: Err(error),
        },
        Command::TrashList { .. } => Response::TrashList {
            id,
            result: Err(error),
        },
        Command::RestoreTrash(_) => Response::RestoreTrash {
            id,
            result: Err(error),
        },
        Command::EmptyTrash => Response::EmptyTrash {
            id,
            result: Err(error),
        },
        Command::ImportPreviewFile(_) | Command::ImportPreviewContent { .. } => {
            Response::ImportPreview {
                id,
                result: Err(error),
            }
        }
        Command::ImportFile(_) | Command::ImportContent { .. } => Response::Import {
            id,
            result: Err(error),
        },
        Command::SetTags { .. } => Response::SetTags {
            id,
            result: Err(error),
        },
        Command::SetNote { .. } => Response::SetNote {
            id,
            result: Err(error),
        },
        Command::RenameTag { .. } => Response::RenameTag {
            id,
            result: Err(error),
        },
        Command::ListSavedSearches | Command::SaveSearch { .. } | Command::DeleteSavedSearch(_) => {
            Response::SavedSearches {
                id,
                result: Err(error),
            }
        }
        Command::PruneTags => Response::PruneTags {
            id,
            result: Err(error),
        },
        Command::UnusedTagCount => Response::UnusedTagCount {
            id,
            result: Err(error),
        },
        Command::SyncHashtags => Response::SyncHashtags {
            id,
            result: Err(error),
        },
        Command::SuggestedTags(_) => Response::SuggestedTags {
            id,
            result: Err(error),
        },
        Command::TagSuggestions { .. } => Response::TagSuggestions {
            id,
            result: Err(error),
        },
        Command::ResetTagColor(_) => Response::ResetTagColor {
            id,
            result: Err(error),
        },
        Command::BulkTag { .. } => Response::BulkTag {
            id,
            result: Err(error),
        },
        Command::BulkDelete { .. } => Response::BulkDelete {
            id,
            result: Err(error),
        },
        Command::BulkSetRead { .. } => Response::BulkSetRead {
            id,
            result: Err(error),
        },
        Command::SetRead { .. } => Response::SetRead {
            id,
            result: Err(error),
        },
        Command::PreviewFiles(_) => Response::PreviewFiles {
            id,
            result: Err(error),
        },
        Command::ImportFiles { .. } => Response::ImportFiles {
            id,
            result: Err(error),
        },
        Command::AuthorPage(_) => Response::AuthorPage {
            id,
            result: Err(error),
        },
        Command::TopicPage(_) => Response::TopicPage {
            id,
            result: Err(error),
        },
        Command::Gallery(_) => Response::Gallery {
            id,
            result: Err(error),
        },
        #[cfg(feature = "semantic")]
        Command::ImageFilter { .. } => Response::ImageFilter {
            id,
            result: Err(error),
        },
        Command::HistoryList(_) => Response::HistoryList {
            id,
            result: Err(error),
        },
        Command::HistoryDetail(_) => Response::HistoryDetail {
            id,
            result: Box::new(Err(error)),
        },
        Command::UndoLatest => Response::UndoLatest {
            id,
            result: Err(error),
        },
        Command::Export(_) => Response::Export {
            id,
            result: Err(error),
        },
        Command::TagColors => Response::TagColors {
            id,
            result: Err(error),
        },
        Command::SetTagColor { .. } => Response::SetTagColor {
            id,
            result: Err(error),
        },
        #[cfg(test)]
        Command::BlockForTest { .. } => Response::TestAck { id },
        #[cfg(test)]
        Command::PanicForTest => Response::PanicForTest {
            id,
            result: Err(error),
        },
        Command::Shutdown => unreachable!("shutdown has no response"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}

    #[test]
    fn store_handle_is_send_and_sync_for_shell_state() {
        assert_send::<StoreHandle>();
        assert_sync::<StoreHandle>();
        assert_send::<Request>();
        assert_send::<Response>();
        assert_send::<Command>();
    }

    #[test]
    fn request_ids_start_at_one_and_advance_per_issue() {
        let handle = StoreHandle::open_memory().expect("in-memory actor should open");
        assert_eq!(handle.next_request_id(), 1);
        let first = handle.stats();
        let second = handle.stats();
        assert_eq!(first, 1);
        assert_eq!(second, 2);
        assert_eq!(handle.next_request_id(), 3);
        handle.shutdown();
    }

    #[test]
    fn feed_commands_coalesce_to_the_latest_pending_request() {
        let handle = StoreHandle::open_memory().expect("in-memory actor should open");
        let (entered_tx, entered_rx) = bounded(1);
        let (release_tx, release_rx) = bounded(1);
        handle.issue(Command::BlockForTest {
            entered: entered_tx,
            release: release_rx,
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the actor should reach the blocking command");

        // Three feed requests arrive while the actor is busy. Later ones
        // replace the pending mailbox payload; earlier ones are dropped.
        let first = handle.feed(BookmarkQuery {
            limit: 1,
            ..BookmarkQuery::default()
        });
        let second = handle.feed(BookmarkQuery {
            limit: 2,
            ..BookmarkQuery::default()
        });
        let third = handle.feed(BookmarkQuery {
            limit: 3,
            ..BookmarkQuery::default()
        });
        release_tx.send(()).expect("release the actor");

        let mut responses = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match handle.try_recv_event() {
                StoreRecv::Response(response) => {
                    let done = matches!(response, Response::Feed { id, .. } if id == third);
                    responses.push(response);
                    if done {
                        break;
                    }
                }
                StoreRecv::Empty => {
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                StoreRecv::Disconnected => break,
            }
        }

        let feed_ids: Vec<RequestId> = responses
            .iter()
            .filter_map(|response| match response {
                Response::Feed { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(
            feed_ids,
            vec![third],
            "only the newest pending feed may run; first={first} second={second}"
        );
        assert!(
            responses
                .iter()
                .any(|response| matches!(response, Response::TestAck { .. })),
            "the blocked command still answers"
        );
        handle.close();
    }

    #[test]
    fn non_feed_command_queue_is_bounded_and_reports_full() {
        let handle = StoreHandle::open_memory().expect("in-memory actor should open");
        let (entered_tx, entered_rx) = bounded(1);
        let (release_tx, release_rx) = bounded(1);
        handle.issue(Command::BlockForTest {
            entered: entered_tx,
            release: release_rx,
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the actor should reach the blocking command");

        let mut accepted = 0usize;
        let mut full_error = None;
        for index in 0..MAX_PENDING_COMMANDS + 8 {
            match handle.try_send(Request::new(10_000 + index as RequestId, Command::Stats)) {
                Ok(()) => accepted += 1,
                Err(error) => {
                    full_error = Some(error);
                    break;
                }
            }
        }
        assert_eq!(
            accepted, MAX_PENDING_COMMANDS,
            "the ordinary command queue must stop at its bound"
        );
        let error = full_error.expect("an overfull queue must report a typed error");
        assert!(
            error.message().contains("full"),
            "unexpected queue error: {error}"
        );

        release_tx.send(()).expect("release the actor");
        handle.close();
    }

    #[test]
    fn a_dispatch_panic_becomes_a_typed_error_and_stops_the_actor() {
        let handle = StoreHandle::open_memory().expect("in-memory actor should open");
        let id = handle.issue(Command::PanicForTest);
        let response = handle
            .recv_timeout(Duration::from_secs(5))
            .expect("the contained panic should answer");
        assert_eq!(response.request_id(), id);
        match response {
            Response::PanicForTest {
                id: response_id,
                result,
            } => {
                assert_eq!(response_id, id);
                let error = result.expect_err("a panic must become a typed error");
                assert!(
                    error.message().contains("panicked"),
                    "unexpected panic error: {error}"
                );
            }
            other => panic!("expected the panic response, got {other:?}"),
        }
        assert!(
            handle.is_stopped(),
            "the actor must expose its terminal state"
        );

        // Later requests hand out ids but are not queued, and the stream ends
        // in a detectable disconnected state rather than waiting forever.
        let _unanswered = handle.stats();
        assert!(handle.recv_timeout(Duration::from_millis(100)).is_none());
        let event = loop {
            match handle.try_recv_event() {
                StoreRecv::Response(_) => continue,
                other => break other,
            }
        };
        assert!(
            matches!(event, StoreRecv::Disconnected),
            "expected a disconnected stream after the panic, got {event:?}"
        );
        handle.close();
    }

    #[test]
    fn a_panic_rejects_already_queued_requests_with_typed_errors() {
        let handle = StoreHandle::open_memory().expect("in-memory actor should open");
        let (entered_tx, entered_rx) = bounded(1);
        let (release_tx, release_rx) = bounded(1);
        handle.issue(Command::BlockForTest {
            entered: entered_tx,
            release: release_rx,
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the actor should reach the blocking command");
        let panic_id = handle.issue(Command::PanicForTest);
        let queued_id = handle.stats();
        release_tx.send(()).expect("release the actor");

        let mut panic_error = None;
        let mut queued_error = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while panic_error.is_none() || queued_error.is_none() {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let response = match handle.recv_timeout(remaining) {
                Some(response) => response,
                None => break,
            };
            match response {
                Response::PanicForTest { id, result } if id == panic_id => {
                    panic_error = result.err();
                }
                Response::Stats { id, result } if id == queued_id => {
                    queued_error = result.err();
                }
                _ => {}
            }
        }
        let panic_error = panic_error.expect("the panic is a typed error");
        assert!(panic_error.message().contains("panicked"));
        let queued_error = queued_error.expect("the queued request is answered with an error");
        assert!(
            queued_error.message().contains("panicked"),
            "queued request should receive the stop error: {queued_error}"
        );
        assert!(handle.is_stopped());
        handle.close();
    }

    #[test]
    fn a_panic_drops_the_archive_cleanly_for_reopen() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("bookmarks.db");
        let handle = StoreHandle::open(&path).expect("disk actor should open");
        let import_id = handle.import_content(
            "bookmarks.json",
            include_str!("../../../fixtures/import/bookmarks.json"),
        );
        match handle
            .recv_timeout(Duration::from_secs(5))
            .expect("import answers")
        {
            Response::Import { id, result } => {
                assert_eq!(id, import_id);
                assert_eq!(result.expect("import"), 3);
            }
            other => panic!("expected import response, got {other:?}"),
        }
        handle.issue(Command::PanicForTest);
        let response = handle
            .recv_timeout(Duration::from_secs(5))
            .expect("contained panic answers");
        assert!(matches!(
            response,
            Response::PanicForTest { result: Err(_), .. }
        ));
        handle.close();

        let reopened = StoreHandle::open(&path).expect("archive reopens after the actor stopped");
        let feed_id = reopened.feed(BookmarkQuery {
            limit: 10,
            ..BookmarkQuery::default()
        });
        match reopened
            .recv_timeout(Duration::from_secs(5))
            .expect("reopened feed answers")
        {
            Response::Feed { id, result } => {
                assert_eq!(id, feed_id);
                assert_eq!(result.expect("reopened feed").total, 3);
            }
            other => panic!("expected feed response, got {other:?}"),
        }
        reopened.close();
    }
}
