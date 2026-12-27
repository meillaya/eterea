# Research brief: the next high-value improvements for eterea

Date: 2026-12-27
Area: product and engineering research
Scope: the current working tree (base `e028e4d`, plus the uncommitted doc/CI
updates). This stage was read-only for application code: no `src`, `docs`,
workflow or Cargo file was modified.
Seed: [`2026-11-17-critical-audit.md`](2026-11-17-critical-audit.md)
and [`2026-12-01-state-refresh.md`](2026-12-01-state-refresh.md).

This brief was produced during the audit stage, before the remediation wave
described in [`2026-12-27-critical-audit.md`](2026-12-27-critical-audit.md).
It is the next-pass research agenda; see the audit report for the findings that
were fixed in the same pass.

The brief is based on the code and the design documents. Each seed item was
re-checked against the tree before it was accepted or rejected. The old
"top 12" list is now largely shipped, so the useful question is not "what is
still on that list" but "which shipped features still depend on a step only a
terminal user can perform, and which contracts are still weaker than the
features around them".

---

## 1. Executive summary

The tree has moved well past the November audit. Backup, trash and multi-step
undo, threads, tag management, the unread queue, import progress/cancel and
`.zip` import, composable filters and saved searches, notes, relevance-ranked
search with FTS coverage, the lightbox/video controls, calendar navigation and
the graph work are all present. (Section 2 lists the evidence.)

The next layer of problems is different, and it is concentrated in three
places:

1. **Preparation is outside the app.** Several features only function once a
   command-line pass has filled a derived table: the colour gallery needs
   `media-index`; semantic search needs `embedding-index`; image search needs
   `media-embed`; the offline promise needs `media-vault --fetch`. The desktop
   can install the models but cannot run any of those passes. The draft release
   tarball ships only `eterea` (no `eterea-cli`), so the gallery is permanently
   empty there, and the headless harness currently *asserts* that empty state
   for a fixture that has eight media rows.
2. **The semantic path is ahead of its contract.** Text-vector results have no
   minimum-similarity floor (the design document calls one "mandatory"), any
   facet silently drops the reader back to keyword-only ranking, and the
   reported total is capped at 200 candidates. A reader who turns semantic
   search on cannot tell when it silently stops working.
3. **Two reader-facing contracts are still count-based.** Feed pages are
   fetched with `LIMIT/OFFSET`, while the row that determines the next offset
   can leave the filtered set as the reader marks it read, favourites it or
   edits its tags. Import counts omit rows the parsers skipped. Both make the
   archive look smaller than it is.

Seven recommendations follow, ranked. Each has: current-state evidence, why it
matters (with a concrete failure), the implementation plan at file/module
level, acceptance criteria, risks and priority.

| # | Recommendation | Priority | Confidence | Effort | Primary impact |
| :-: | --- | :-: | :-: | :-: | --- |
| 1 | Bring media preparation in-app: gallery palettes first, then offline prefill | P1 | High | M | Gallery is dead without a terminal; offline is incomplete |
| 2 | Build the semantic index from the app, not the terminal | P1 | High | M–L | Semantic search is inert until a CLI pass runs |
| 3 | Make semantic results trustworthy: floor, filters, totals, provenance | P1 | High | M–L | Misleading results and a silent 200-result cap |
| 4 | Gate the shipped semantic build and the headless UI matrix in CI | P2 | High | S–M | Semantic/manual-only gates can regress unnoticed |
| 5 | Make feed paging mutation-safe | P2 | High | M | Posts skipped while a filtered feed is read |
| 6 | Report skipped import rows and zip entries | P2 | High | M | Silent gaps in an import look like complete data |
| 7 | Let notes be browsed, not just written | P2 | High | S–M | Notes are effectively write-only after they are saved |

**Priority scale used here:** P0 = data loss, security/privacy failure or a
guaranteed crash; P1 = clear user-visible breakage of a shipped feature;
P2 = a quality, trust or maintainability gap that is worth a pass but does not
currently crash or lose data. No P0 was supported by the evidence found in this
workstream.

---

## 2. What is already shipped (checked, so the next pass does not redo it)

The Nov-17 "top 12" backlog is substantially closed. A spot-check of the
current code, not the changelog:

| Seed item | Current status | Decisive evidence |
| --- | --- | --- |
| Backup, integrity check, restore | Shipped. Rotating pre-migration copies, manual copies, `integrity_check`/`foreign_key_check`, validated restore through SQLite's backup API. | `src/backend/src/storage/backup.rs`; `src/app/src/store.rs` (`BackupNow`, `IntegrityCheck`, `RestoreBackup`); `docs/architecture.md` "Persistence" |
| Trash + multi-step undo | Shipped. Delete snapshots, trash listing/restore/empty, history with undo. | `src/backend/src/storage/trash.rs`; `src/backend/src/storage/history.rs`; `StoreHandle::restore_trash` |
| Thread view | Shipped for sources that carry `conversation_id`; honest single-post fallback otherwise. | `src/backend/src/storage/read_queries.rs:70`; `src/backend/src/storage/schema.rs:21`; `docs/design/SPEC.md` "Threads" |
| Tag management | Shipped: rename/merge, prune, autocomplete, colour reset, suggestions. | `src/backend/src/storage/tag_management.rs:48`, `:170`; tag sheet in `src/desktop/src/app.rs` |
| Unread queue | Shipped (`cmd-n` / `next unread`), falls back to the unread filter. | `src/desktop/src/app.rs:5567` |
| Import honesty: `.zip`, progress, cancel, per-file errors, preview parity | Shipped for the file level. The remaining gap is per-row/per-entry skips (Recommendation 6). | `src/backend/src/ingestion/mod.rs:65`; `src/app/src/services/app/import.rs:137`; `Command::ImportFiles` |
| Relevance ranking + FTS coverage | Shipped: FTS `bm25`, query syntax, quote/alt/link/note columns. | `src/backend/src/storage/filtered_queries.rs:118`; `src/backend/src/storage/schema.rs:121-130`; `src/backend/src/search/query_syntax.rs` |
| Composable filters + saved searches | Shipped. | `src/app/src/types.rs:38-55`; `src/app/src/services/app/saved_searches.rs` |
| Notes: editor, index, export round-trip | Shipped, but with no browse facet (Recommendation 7). | `src/desktop/src/app.rs:5599`; `src/backend/src/storage/schema.rs:123` |
| Lightbox/video controls, calendar, graph scale, gallery UI | Shipped as UI; gallery data preparation is the gap (Recommendation 1). | `docs/features.md`; `src/desktop/src/app.rs` route handlers |
| Atomic `settings.json`, contrast token test, single-instance lock, transient image retries | Shipped. | `src/desktop/src/settings.rs:3`; `src/desktop/src/theme.rs:87`; `src/desktop/src/main.rs:22`; `src/desktop/src/images.rs:454` |
| Headless UI matrix | Present with 136 captures and accessibility/copy checks. Not wired into CI (Recommendation 4). | `verification/ui/matrix.json`; `docs/verification/ui-harness.md:77` |

Still open from the seed and relevant here: offset-based paging
(`B-app-store-1/4`; Recommendation 5) and parser row loss (`B-CD-6`;
Recommendation 6). Other seed defects not listed here are reliability or
data-integrity questions that belong to the bug-audit workstream, and this brief
does not re-litigate them. For example, the store thread still has no panic
containment and `shutdown()` is still never called from `main`; those are
reliability fixes, not product research, and the release profile's
`panic = "abort"` means catch-unwind has to be a deliberate design choice, so
they are not repeated here.

---

## 3. Recommendations

### 1. Bring media preparation in-app: the gallery is dead without a terminal

**Priority: P1 · Confidence: high · Effort: M (S for the model-free pass)**

#### Current-state evidence

- The gallery is an ordinary route in every build: `src/desktop/src/app.rs:163`
  registers `gallery`, and `Route::Gallery` loads `gallery_snapshot` without a
  feature gate (`src/desktop/src/app.rs:1179-1190`).
- The only code that fills `media_analysis` is the CLI's `media_index` pass.
  `store_media_analysis` has no production caller outside
  `src/backend/src/main.rs` (grep finds only the CLI and tests). The pass starts
  at `src/backend/src/main.rs:1320`.
- That pass is compiled only with the `semantic` feature:
  `#[cfg(feature = "semantic")]` at `src/backend/src/main.rs:1319`, and the
  dispatch entry is gated the same way at `src/backend/src/main.rs:88-90`.
- The palette analysis itself is model-free: `docs/design/colour-gallery.md:15-18`
  says "Palette analysis therefore works in default builds", and the code it
  calls (`eterea_media::analyse_image`) is unconditional. The only reason it is
  unreachable is the feature gate and the missing in-app caller.
- The desktop never invokes `media-index`, `media-thumbs`, `media-vault` or
  `media-embed` (grep of `src/desktop` and `src/app` returns nothing). The
  desktop *does* spawn `eterea-cli` for `model-install`
  (`src/desktop/src/app.rs:11003-11012`), so the pattern exists.
- The release tarball ships only `eterea`; it does not include `eterea-cli`
  (`README.md:68-70`; `scripts/package-linux-release.sh:352` copies only
  `${BIN}`). The package build is feature-off
  (`scripts/package-linux-release.sh:133-134`). So the tarball has no way at all
  to fill the gallery.
- The empty state is a false statement. `src/desktop/src/app.rs:7093` renders
  `no saved media` whenever `state.gallery` is empty, which is exactly the
  unanalysed state. The design document itself calls this out at
  `docs/design/colour-gallery.md:182-183` ("a fresh archive shows the empty
  state above").
- The headless matrix freezes the defect: route `gallery` is expected to show
  `no saved media` (`verification/ui/matrix.json:734-739`) while the main fixture
  carries eight media rows (`verification/ui/fixtures/x-api-v2-demo.json`,
  `includes.media` has 8). There is no gallery-with-tiles capture.
- Reproduced against a temp archive with the current default CLI: ingesting
  that fixture inserted 8 bookmarks and 8 media rows, left 0 `media_analysis`
  rows, and queued 8 rows in `media_palette_queue`. The queue is being filled
  by the schema triggers; nothing consumes it.

#### Why it matters

A reader imports their bookmarks in the desktop app, opens `gallery`, and is
told they have no saved media. The images are in the archive and in the feed.
There is no button that fixes it; on the release tarball there is not even a
CLI that could. The same missing-preparation problem affects the offline vault:
the feature list says every fetched image is kept forever and
`eterea-cli media-vault --fetch` preloads the rest (`docs/features.md:131-136`),
but the app only exposes the vault count and a clear button
(`src/desktop/src/app.rs:10548-10575`). A reader who never opens each image has
no way to make the archive fully offline.

This is the single clearest "shipped but unreachable" gap in the current tree.
The failure is deterministic and affects every default build.

#### Implementation plan (smallest safe fix first)

1. **Un-gate the model-free work.** Remove the `semantic` gate from the
   `media-index` and `media-status` dispatch arms and from `media_index` /
   `media_display_url` in `src/backend/src/main.rs:88-95,1316-1320`. The pass
   only uses `eterea_media::analyse_image`, the media cache and
   `Database::store_media_analysis`, all of which are always compiled. Leave
   `media-embed` and `image-search` gated.
2. **Extract the pass from `main.rs`** into a module the app can call, for
   example `src/backend/src/media_prep.rs` (or the existing
   `storage/media_index.rs` for the queue side): input `(Database, cache/vault
   paths, limit, cancel flag)` and output progress ticks plus counts. Keep
   `eterea-cli media-index` as a thin wrapper so the CLI contract does not
   change.
3. **Add an `AppServices` entry point** in
   `src/app/src/services/app/gallery.rs` (for example
   `gallery_prep_status()` and `analyse_pending_gallery(cancel, on_event)`).
   It drains `pending_media_palettes`, reads bytes from the vault first and the
   bounded cache second, calls `analyse_image`, stores the palette and size,
   and drops permanently unreadable rows the way the CLI does. The
   `--fetch` behaviour remains an explicit opt-in; default is offline-only.
4. **Run it on a worker thread** using the existing `start_media_repair` /
   progress-channel pattern (`src/desktop/src/app.rs:4753-4961`): its own
   `Database` connection, a cancellation flag, and progress in the footer. Add a
   palette command `analyse gallery` (and a Settings → media row) so the action
   is reachable by pointer and keyboard.
5. **Make the empty state honest.** The gallery snapshot (or a small status
   query) reports `total_media` and `analysed`/`pending`. Show `no saved images`
   only when the media table is empty; otherwise show `images not analysed` with
   an `analyse images` action. This is a SPEC/COPY change
   (`docs/design/SPEC.md` Gallery states).
6. **Phase two, same runner:** add an explicit `download images` action that
   drains `media_vault_targets` through the existing media fetch trust boundary,
   with progress and cancel. The fill loop already exists in
   `src/backend/src/main.rs:239-...`; it should be extracted, not reimplemented.
   The app already has the vault read/write manager, so this is mostly plumbing
   and UI.
7. **Verification:** add a service test that builds a media row, writes one
   image into a temp vault/cache, runs the pass, and asserts the palette and the
   gallery snapshot. Add a UI matrix fixture with pre-seeded palettes and assert
   tile count/labels instead of `no saved media` for a media-bearing archive.

#### Acceptance criteria

- In a default (feature-off) build, after importing the media fixture and
  running `analyse gallery`, the gallery shows tiles; a second run reports zero
  pending.
- The gallery empty state distinguishes "no saved images" from "images not
  analysed" and offers the action in the latter case.
- Cancelling preserves pending queue rows; a later run resumes. No network is
  used unless the user chooses the fetch variant.
- `eterea-cli media-index` still works in a default build (the command is no
  longer feature-gated).
- A headless fixture with seeded palettes renders tiles and the matrix records
  the non-empty wall; the current `no saved media` expectation is changed.
- (Phase two) a completed `download images` run makes the archive renderable
  with the network disabled, and reports counts/failures.

#### Risks and dependencies

- Decoding thousands of images is CPU-heavy; it must stay off the UI thread and
  must check cancellation between images. The CLI already does this at roughly
  tens of images per second; the in-app run should show the same order.
- The worker must not hold a connection across `restore backup`; cancel and
  join prep workers before a restore, or restore must invalidate them. The
  existing repair worker has the same issue and should be coordinated in the
  same change.
- `media-index` un-gating increases what a default `eterea-cli` can do but not
  its model/runtime footprint. The media crate is already a dependency.
- Empty-state copy and the matrix expectation change; update
  `docs/design/colour-gallery.md:182-183`, `docs/design/SPEC.md` Gallery
  states, and `docs/features.md:75-90` in the same pass.

---

### 2. Build the semantic index from the app, not the terminal

**Priority: P1 · Confidence: high · Effort: M–L**

#### Current-state evidence

- The storage contract is already shaped like a queue: triggers enqueue on
  bookmark insert and text update (`src/backend/src/storage/schema.rs:322-332`)
  and on quoted-post changes (`:334-344`), and `Database::pending_embeddings`,
  `pending_embedding_count` and `store_embedding` already exist
  (`src/backend/src/storage/semantic.rs:60-108`). The module's own header says
  "the desktop app does not call these methods yet"
  (`src/backend/src/storage/semantic.rs:4-6`).
- The only consumer is `eterea-cli embedding-index`
  (`src/backend/src/main.rs:1136-1231`), which is compiled only with the
  `semantic` feature (`src/backend/src/main.rs:80-83`). The document builder
  `document_text` is also inside the CLI and the feature gate
  (`src/backend/src/main.rs:1117-1132`); it is not shared with a service.
- The desktop has the model installation UI
  (`src/desktop/src/app.rs:10605-10665`) and the semantic toggle
  (`:6059-6080`, `:4362-4371`), but its command list (`:157-197`) contains no
  indexing command, and the Settings media/maintenance rows contain no index
  action. `grep` for `embedding-index`/`media-embed` in `src/desktop` and
  `src/app` returns nothing; only `model-install` is spawned
  (`:11003-11012`).
- `semantic_page` reads vectors and silently gets an empty list when there are
  none (`src/app/src/services/app/semantic.rs:417-426`); with the keyword list
  still present, the reader sees keyword results while the field says
  `semantic on` (`src/desktop/src/app.rs:6064-6069`). With the text model not
  installed, `embedder()` returns a developer-facing error
  ("semantic model not found at ... set ETEREA_EMBED_MODEL or download ...",
  `src/app/src/services/app/semantic.rs:360-369`) which is stored and shown as
  the feed error (`src/desktop/src/app.rs:2970-2982`).
- The image path is the same: `media_embedding_queue` is filled by triggers
  (`src/backend/src/storage/schema.rs:380-398`) but only `eterea-cli media-embed`
  reads it; the gallery image filter and semantic image list depend on that
  table.
- A temp ingest of the eight-post UI fixture with the default CLI left 8 rows
  in `embedding_queue` and 8 in `media_embedding_queue`, with 0 rows in
  `post_embeddings` and `media_embeddings`: the queues are populated on import
  and nothing in the default build drains them.
- The design document already describes the missing piece:
  "A background indexer in the existing store actor: drain the queue in batches
  of 8 ... show progress in the status line"
  (`docs/design/semantic-search.md:176-179`).

#### Why it matters

The Nix package compiles semantic search in by default, and Settings can
download both models. Nothing in the app ever writes a vector. A reader who
installs the model and turns semantic search on gets keyword results (or an
error if a file is missing), and every new import keeps enqueueing rows that
are never read.
The feature is effectively inert for any user who does not know about the CLI,
and the Nix package is the only distribution that compiles it. The gallery's
image filter has the same emptiness.

This is also a fairness/honesty problem: the UI advertises semantic search, the
Settings page says the model is installed, and the main effect of an import is
a growing invisible backlog.

#### Implementation plan

1. **Share the document builder.** Move `document_text` out of
   `src/backend/src/main.rs:1117-1132` into the core (for example
   `src/backend/src/semantic_document.rs`, behind the same `semantic` feature)
   and have both the CLI and the app use it. Keep the format stable: index the
   same fields search already covers, one vector per post.
2. **Extract the index loops** from `embedding_index` (`main.rs:1136-1231`) and
   `media_embed` into reusable functions. The text loop already drains
   `pending_embeddings` in batches. The image loop should resolve a pending
   media row to its display URL and use the vault/cache first, then the
   explicit fetch path, and call `SiglipVision::embed_image`. Keep the CLI as a
   wrapper.
3. **Run both as workers in the app**, modelled on
   `repair_missing_media` (`src/app/src/services/repair.rs`) and its desktop
   start/cancel/progress plumbing (`src/desktop/src/app.rs:4753-4961`): a
   thread with its own `Database` connection, a cancellation flag, batches
   (8 is the measured working size), and a progress callback. Do not run this
   on the store actor: a 12k-post index takes roughly 25 minutes
   (`docs/design/semantic-search.md`, shipped-pipeline measurement), and the
   actor must stay free for navigation.
4. **Add app/service status and commands.** Return
   `{ model_installed, indexed, pending }` for text and image indexes.
   Add palette/Settings commands `build text index`, `build image index` and
   `cancel indexing`, with progress in the footer (reuse the repair bar). On
   completion bump the archive/derived refresh as appropriate; the vector cache
   already reloads on the `(rows, newest indexed_at)` fingerprint
   (`src/app/src/services/app/semantic.rs:58-103`).
5. **Guard the toggle.** Before flipping `semantic_search`, check that the text
   model exists and the index has vectors. If not, do not switch silently: set
   a status that names the next action (`install the text model`,
   `build the text index`) and offer the Settings row/palette command. Replace
   the raw embedder error in the feed path with the same user-facing message.
   Keep image search additive: a missing image index leaves the image list empty
   (already true) but says so in the image filter instead of implying no match.
6. **Let the queue do the bookkeeping.** A second run processes only rows added
   or changed since the last run; cancel and restart are safe because queue rows
   are deleted only with their vector in one transaction
   (`src/backend/src/storage/semantic.rs:96-108`). Coordinate with backup
   restore/cancel as in Recommendation 1.
7. **Tests without the model.** Put the batch loop behind a small embedder
   trait and test it with synthetic vectors; test the readiness/guard logic by
   injecting model paths that exist or are absent. The real ONNX tests remain
   ignored, as they are today.

#### Acceptance criteria

- In a semantic build, a fresh archive shows `pending = N`; `build text index`
  processes all rows with visible progress and a cancel action; the second run
  reports nothing pending. Semantic-only queries then return results that
  keyword search does not.
- Cancelling mid-run leaves the unprocessed rows queued; a restart resumes and
  never duplicates vectors.
- With the text model absent or the index empty, turning semantic search on
  produces an actionable status and no blank/error feed; it never takes the
  reader to an empty archive.
- The image index can be built from local vaulted/cached bytes (with an
  explicit fetch variant), and the gallery image filter then returns tiles.
- Model/index status is visible in Settings and drives the guard.
- New-import rows are visibly pending rather than silently enqueued.
- Indexer tests run in CI without ONNX or model files.

#### Risks and dependencies

- **Memory and time.** The int4 text tower loads at roughly 250–300 MB RSS and
  the SigLIP exports are another ~394 MB on disk; a worker model plus the
  query-path model can double the loaded memory if search is used while
  indexing. Prefer one shared model instance (the types use interior `Mutex`es)
  or state that search is paused/uses the existing instance; show the cost
  before the first run. Measure on the reference host; do not promise a time
  based on the CLI's 25 minutes without re-measuring in-app.
- **Restore/worker coordination** as R1; workers must be cancelled before a
  backup restore and should not hold a connection across it.
- **Wrong model metadata.** The CLI takes `--model-name`; the app must use
  `DEFAULT_MODEL` / `SIGLIP_MODEL_NAME` consistently or the index becomes
  invisible to readers (`semantic.rs` loads `DEFAULT_MODEL`).
- **Cancellation granularity** is per batch; a long batch can overrun the
  cancel. Batch 8 is a good compromise and is already measured.

---

### 3. Make semantic results trustworthy: floor, filters, totals, provenance

**Priority: P1 · Confidence: high · Effort: M–L**

#### Current-state evidence

- **No text similarity floor.** `semantic_page` takes the top
  `HYBRID_CANDIDATES` (200) vectors from `rank_rows`
  (`src/app/src/services/app/semantic.rs:422-426`) with no minimum. The image
  path has `IMAGE_MIN_SIMILARITY = 0.10`
  (`src/backend/src/storage/semantic.rs:45`); the text path has nothing.
  The design document is explicit: "Semantic search also produced clearly wrong
  neighbours when the archive has nothing close: `what causes inflation`
  returned unrelated posts with top similarity 0.70. A similarity floor is
  mandatory, not optional." (`docs/design/semantic-search.md:132-134`), and
  proposed item 5 repeats it (`:188-193`).
- **Filters silently disable semantic ranking.** `semantic_page` computes
  `has_other_filters` and returns `self.query_bookmarks(query)` when any facet
  is set (`src/app/src/services/app/semantic.rs:387-397`). The UI keeps saying
  `semantic on`, so adding one `author:` or tag filter quietly changes the
  retrieval model. The design called for applying facets in SQL before the
  union (`docs/design/semantic-search.md:183-184`).
- **The total is capped and therefore a lie.** The function's own doc says
  "the reported total is capped there" (`semantic.rs:380-384`); it sets
  `total = fused.len()` (`:453`), and fusion can only return up to 200 ids per
  side. A broad query with thousands of keyword matches reports at most 200
  results and stops paging there. `HYBRID_CANDIDATES = 200` is at
  `src/backend/src/storage/semantic.rs:29`.
- **Provenance is image-only.** The card can say `matched by image`
  (`matched_by_image` is set at `semantic.rs:468-476`), but there is no
  equivalent for a post that came only from text vectors; the design's
  explainability item (`docs/design/semantic-search.md:194-195`) is unmet.
  Highlighting is keyword-only already, which is good.
- **Per-keystroke semantic queries.** `search_key` calls `request_feed` for
  every key (`src/desktop/src/app.rs:4349-4351`); only the gallery image filter
  is debounced (`:2318-2360`). A semantic query costs tens of milliseconds
  after warmup and more on first load; a ten-character query can enqueue ten
  requests and delay the next read/favourite behind them.

#### Why it matters

The semantic toggle is a promise about ranking. Today a reader can:

- type a query with no relevant posts and get confidently wrong results at the
  top because an unrelated semantic neighbour is weighted 2:1 against keyword
  matches;
- add a tag or `author:` filter, keep the `semantic on` chip, and silently lose
  semantic ranking;
- run a broad query and stop at 200 results with no hint that the archive has
  more;
- see an unexplained result that matched no typed word and has no "matched by
  meaning" note.

That is the difference between a useful local search and one the reader stops
trusting. The design document already committed to the floor and to
SQL-before-union; this recommendation finishes the contract.

#### Implementation plan

1. **Add a text floor and make it testable.** Introduce a constant (for
   example `TEXT_MIN_SIMILARITY`) in `src/backend/src/storage/semantic.rs`,
   calibrated on the reference archive with the existing calibration approach.
   The design says a value near 0.72 suppressed the worst query for this model;
   keep it in one place (and, if the settings UI grows, persist it with an
   explanatory debug readout). Change the vector candidate collection to score
   above the floor and then truncate, not truncate first and filter.
2. **Make filtering part of the retrieval, not a fallback.** Reuse the SQL
   predicate builder in `src/backend/src/storage/filtered_queries.rs` (the same
   `build_query_predicate` / conditions used by `search_query_page`) to get
   the filtered keyword list and an allowed-id predicate for the vector side.
   Apply the facet predicate before fusion. Keep the keyword-only path as the
   fast path when no text query is present, and treat a filter-only query as
   ordinary filtered paging.
3. **Stop reporting a capped total.** Either:
   - (preferred, matches the design) materialize the ranked `(score, id)` list
     for the query and page it, with the total being the number of ids the
     reader can actually reach; or
   - if a candidate cap must remain, report it honestly: a `truncated` /
     `has_more` signal and a copy that says the result set is limited rather
     than a total that silently shrinks.
   Add the snapshot/token in the same place as Recommendation 5 so ranked
   paging and mutation invalidation share one mechanism.
4. **Add provenance.** Add a transient `matched_by_semantic` (or generalize
   `matched_by_image` to a small enum) on the returned bookmark/page item and
   render a quiet note when a result came only from vectors/images. Leave the
   existing keyword highlighter untouched for keyword hits.
5. **Debounce/coalesce semantic input.** Mirror the gallery filter's 120 ms
   debounce for the semantic search field, or have the store actor coalesce
   superseded feed requests (keep only the newest for a key). The plain FTS path
   can keep its immediate behavior.
6. **Test without the model.** Split the query vector out of `semantic_page`
   (a `query_vector`-accepting internal function plus a thin `embedder()`
   wrapper) and test floor, filtered fusion, totals and provenance with
   synthetic vectors. The current model-dependent test is ignored
   (`src/app/src/services/app/semantic.rs:533`).

#### Acceptance criteria

- With synthetic vectors, a query whose best vector is below the floor returns
  only keyword matches; a query with close vectors still fuses them.
- Turning on semantic search and adding `tag:`, `author:`, a date range,
  favorite or unread keeps fusion ranking and the filter; it does not silently
  fall back to keyword.
- A broad query whose true match count exceeds 200 either pages beyond 200 or
  reports a truthful truncation; `total` and `has_more` agree.
- A post found only by text vectors or images says so; keyword-only results
  keep keyword highlighting.
- Typing a multi-word semantic query issues one settled query after the pause,
  not one per character.
- Retrieval tests run in CI without ONNX files.

#### Risks and dependencies

- **Calibration is model- and archive-dependent.** The design says not to copy
  Xray's 0.76; use the measured EmbeddingGemma distribution and document how it
  was calibrated. A fixed floor may need a per-model/per-archive review later.
- **Performance of filter-aware fusion.** Fetching allowed ids and scanning
  vectors after filtering costs more than the unfiltered top-200 path. Measure
  the common filtered cases; if the allowed-id set is huge, prefer a SQL join
  against the vector side or materialize once per query.
- **Paging and mutation.** A materialized ranked list must be invalidated on
  imports, deletes, note/tag edits and reindexing; this is the same contract as
  Recommendation 5. Do them together.
- **RRF determinism.** Ties must stay deterministic by date/id, as the pure
  fusion already does (`src/logic/src/semantic.rs:82-120`). Keep the snapshot
  ordering stable across pages.
- The image list currently uses a default-ignore of missing model/index; keep
  that additive behavior and only improve the explanation.

---

### 4. Gate the shipped semantic build and the headless UI matrix in CI

**Priority: P2 · Confidence: high · Effort: S–M**

#### Current-state evidence

- CI's Rust job runs fmt, clippy, tests and a release build without any feature
  flags, then a performance baseline
  (`.github/workflows/ci.yml:48-61`). The Nix package builds the desktop with
  `eterea-desktop/semantic` (`flake.nix:119-130`), and that is the default
  package (`flake.nix:126-130`). No workflow step builds or tests with
  `semantic` (grep for `semantic` in `.github/workflows/` is empty).
- The feature carries substantial code: `src/backend/src/semantic_model.rs`,
  `src/backend/src/siglip_model.rs`, `src/app/src/services/app/semantic.rs`,
  desktop commands and toggles. A compile or logic break there passes every
  current CI job and first appears when a Nix user builds the default package.
- The headless UI matrix is not a CI gate. `verification/ui` contains 136
  captures and accessibility/copy checks (`docs/verification/ui-harness.md:77`),
  and the only references to `ui-harness` are in the script and its docs. The
  release checklist treats it as a manual step
  (`docs/operations/release-readiness.md:23`). A UI change can merge with
  broken copy, a11y roles or clipping.
- The docs already drifted because counts are manual: the harness documents
  136 captures (`docs/verification/ui-harness.md:77`) while release-readiness
  still claims `128/128` (`docs/operations/release-readiness.md:23`) and the
  changelog says 130. There is no job that would notice.
- The repository has cheap validators that CI never runs:
  `scripts/check-doc-links.py`, `scripts/validate-github-workflows.py`, and
  `scripts/copy-lint.py` (the latter currently only through the UI harness
  aggregate). `docs/operations/release-readiness.md` lists them as local gates.

#### Why it matters

The most valuable verification assets in the repository are manual. The shipped
Nix configuration is compiled nowhere in CI. This is a release-risk and a
velocity problem: every future pass on the recommendations above will touch the
semantic feature and the UI, and any break will be found only on the
maintainer's machine (or by a user). The count drift is the visible symptom of
documents that are not enforced.

#### Implementation plan

1. **Semantic feature job.** Add a `semantic` job (or a matrix dimension) that
   runs, under the same Nix dev shell:
   - `cargo clippy -p eterea-app -p eterea-desktop -p eterea-core --all-targets --features semantic -- -D warnings`
   - `cargo test -p eterea-app --features semantic` and the core semantic tests
     (ignored model tests still skip; unit tests with synthetic vectors must
     run). If a `nix build .#default` is affordable, add it as a slower job
     after the feature check is green; `.github/workflows/ci.yml` already uses
     Nix and caches.
2. **UI matrix job.** Add a job that runs `scripts/ui-harness.sh` under the
   Nix dev shell with Mesa lavapipe. The wrapper already accepts
   `MESA_LAVAPIPE`, `VK_ICD_FILENAMES` and `LD_LIBRARY_PATH`
   (`scripts/ui-harness.sh:31-42`); derive the Mesa path from the dev shell or
   set it explicitly. Start with a path-filtered job (desktop/app/verification
   changes) and upload the failed captures/logs as artifacts; make it required
   once it is stable. A smaller nightly/filtered run is better than another
   year of a manual matrix.
3. **Cheap doc/static job.** Run `python3 scripts/check-doc-links.py`,
   `python3 scripts/validate-github-workflows.py` and
   `python3 scripts/copy-lint.py src/desktop/src` in the Rust job.
4. **Derive counts instead of prose.** Make the harness expose its case count
   and have a tiny check compare the documented counts in
   `docs/verification/ui-harness.md` and
   `docs/operations/release-readiness.md` with the matrix (or replace the
   numbers with links to the matrix). This removes the already-observed
   128/136/130 drift.
5. **Keep the budgets explicit.** New jobs need timeouts and caches; the UI job
   is the candidate for a longer timeout, and the semantic job may need the
   ONNX Runtime download or the Nix pinned ORT. Document the measured CI cost
   in the workflow comments.

#### Acceptance criteria

- A deliberate compile error in a `#[cfg(feature = "semantic")]` module fails a
  required CI job.
- A deliberate change to a user-facing label or a11y role captured by the UI
  matrix fails the UI job (or the documented nightly gate), with the failing
  capture attached.
- Broken local doc links, a new banned phrase in `src/desktop/src`, or a
  workflow semantic-rule violation fails CI.
- The documented UI capture count is derived or checked, not hand-maintained.
- The new jobs have caches and timeouts and stay inside the repository's CI
  budget (current workspace timeout: 45 minutes,
  `.github/workflows/ci.yml:21`).

#### Risks and dependencies

- **CI cost/time.** The semantic build compiles ONNX Runtime and the desktop;
  the UI matrix launches the GPU-drawn shell 136 times. Cache aggressively,
  split the jobs and consider path filters or nightly scheduling before making
  the UI job blocking for every PR.
- **Lavapipe portability.** The wrapper's default Mesa store path is
  host-specific; CI must set `MESA_LAVAPIPE`/`VK_ICD_FILENAMES` from the Nix
  shell or an explicit derivation. The release packaging already has a
  fresh-Xvfb smoke; reuse that setup rather than inventing a second one.
- **Fixture honesty.** The current gallery case asserts `no saved media` on a
  media-bearing fixture; once Recommendation 1 lands, the fixture/expectation
  must change, not be silently deleted. Add a gallery-with-tiles case rather
  than trading one blind spot for another.
- CI is a process improvement; it does not replace the unit/service tests named
  in the other recommendations.

---

### 5. Make feed paging mutation-safe

**Priority: P2 · Confidence: high · Effort: M**

#### Current-state evidence

- The backend page is `LIMIT ? OFFSET ?` (`src/backend/src/storage/filtered_queries.rs:186`)
  with an independent total count (`:202-216`). The shell derives the next
  offset from the number of posts it has already loaded
  (`src/desktop/src/app.rs:1092`).
- The reader can change filter membership without reloading the feed:
  marking read/unread updates the post locally and sends `set_read`
  (`src/desktop/src/app.rs:3867-3875`); favourite toggles locally and sends
  `toggle_favorite` (`:5802-5814`); tag edits go through the tag sheet and
  `archive_edited` deliberately does not reload the feed
  (`:1347-1354`). The unread/favourite/tag predicates are in
  `filtered_queries.rs` and the filter bar maps them in
  `src/desktop/src/app.rs:820-829`.
- `load_more_feed` only uses the loaded count; there is no cursor or snapshot
  token anywhere in `BookmarkQuery` or the `Feed` response.

#### Concrete reproduction

1. Filter the feed to `unread` with, say, 100 unread posts. Page 0 returns 48.
2. Press `r` on the first post (or any one in the loaded page). The row stays
   in the local list; the database now has 47 unread among the original page.
3. Scroll to the bottom; `load_more_feed` sends `offset = 48`. The database
   now has 99 unread rows; skipping 48 starts at the 50th original unread, so
   the 49th is never shown. With several read marks, several rows disappear.
4. A `favorites` filter and un-favourite, or a tag-filtered feed after removing
   that tag in the tag sheet, produce the same shift. The first page's `total`
   also disagrees with the count returned by later pages.

This is the old `B-app-store-1/4` defect: reply attribution is fixed, but the
membership contract is not.

#### Why it matters

Infinite scroll is how the archive is read. Skipping a row is silent: no error,
no gap in the UI, just a bookmark that is never shown until a reload. A reader
who is methodically clearing their unread queue (exactly the workflow the
`cmd-n` queue supports) can lose posts. Favourite and tag views have the same
problem.

#### Implementation plan

1. **Add a real page cursor to the data contract.** For date-ordered lists
   (feed, unread, favorites, tag, author, date, and a saved search with no
   text query), use a keyset cursor on `(tweeted_at, id)` in
   `src/backend/src/storage/filtered_queries.rs` instead of `OFFSET`, and carry
   it on the page request/response in `src/backend/src/storage/query.rs` and
   `src/app/src/types.rs`. The shell computes the cursor from the last loaded
   post and stops using `posts.len()` as the offset.
2. **Handle ranked views explicitly.** FTS (`bm25`) and semantic pages have a
   rank-dependent order; a keyset on date is not the same order. Use the
   snapshot/fused-id mechanism proposed in Recommendation 3 (materialize the
   query's id list and page it), or, as an interim, reload the ranked view from
   the top after an edit that changes indexed content. Do not silently mix the
   two orders.
3. **Invalidate or refresh the right thing on mutations.** Keep
   `archive_edited` cheap where membership cannot change, but when the current
   filter is membership-sensitive (unread vs read, favorites vs favorite,
   tag set, date range, query text), either advance the cursor or re-request
   page 0 anchored on the opened post. A page reply for a superseded token must
   be dropped (the existing `RequestId` check does this for stale replies; carry
   the token too).
4. **Keep totals and has_more honest.** The count query already sites the total
   independently; make the token identify the membership universe so subsequent
   pages and `has_more` agree with it.
5. **Regression tests.** Service-level test using 60 unread posts: read one,
   fetch page 2, assert the union is all 60 without duplicates; repeat for
   favorites and a tag filter. Add a store-actor test for token invalidation.
   Add a headless script (or extend an existing one) that marks read then
   scrolls and asserts the total/seen-id count.
6. **Backward compatibility.** Keep `offset` accepted for existing callers,
   CLI/tests and exports; a cursor is additive. Document the difference in
   `docs/design/SPEC.md` feed behavior and `docs/features.md`.

#### Acceptance criteria

- Marking a post read on the unread filter (or un-favouriting on favorites, or
  removing the active tag) and then scrolling never skips or duplicates a row;
  the first and last pages agree with the total.
- A date-ordered feed page is deterministic by `(tweeted_at, id)` and a ranked
  search page is deterministic by its materialized rank; both remain stable
  across pages.
- Superseded page replies are ignored, and a mutation that invalidates the
  current token triggers one clean refresh rather than a mixed page.
- Existing paging/relevance tests still pass; exports and bulk selection still
  use SQL predicates rather than a page list.

#### Risks and dependencies

- **Ordering and tie-breaks.** `tweeted_at` is stored to seconds; use the same
  `(tweeted_at, id)` tie-break the current SQL uses, and test same-second posts.
- **Memory for ranked snapshots.** Materializing an id list for 100k posts is
  a few MB; decide whether to cap it and how to report the cap. It is the same
  decision as Recommendation 3's total.
- **Cache invalidation.** Imports, deletes, undo, backups and restores all
  change membership; every mutation path that calls `archive_*` must agree with
  the token invalidation. Centralize it in the service/actor boundary rather
  than in each handler.
- **Page/cursor serialization** must not leak user-visible IDs if the token is
  opaque; it is local-only, so a simple opaque token is enough.

---

### 6. Report skipped import rows and zip entries

**Priority: P2 · Confidence: high · Effort: M**

#### Current-state evidence

- The parsers return `Result<Vec<Bookmark>>` and drop malformed rows with a
  log line, not a count. JSON: `warn!("Skipping JSON entry ...")`
  (`src/backend/src/ingestion/json_parser.rs:66-72`) and the v2 path at `:93`.
  CSV: `warn!("Skipping row ...")` (`src/backend/src/ingestion/csv_parser.rs:97`,
  `:220`). Export CSV: `src/backend/src/ingestion/export_parser.rs:114`.
- The zip importer collects skipped entries into a `Vec` and only `info!`s them
  (`src/backend/src/ingestion/mod.rs:71,95,108-114`). The parsed count it reports
  (`bookmarks.len()`, `parsed_entries`) excludes those entries, and the app
  never sees the vector.
- The app's import types have `parsed`, `inserted`, `duplicates` and an
  `error` for a file that fails entirely, but no skipped count:
  `ImportPreview` at `src/app/src/types.rs:162-175`; `ImportFileResult` at
  `:183-194`; `ImportBatchPreview` at `:196-202`. The import service constructs
  these from `parse_import_file` (`src/app/src/services/app/import.rs:137-...`).
- The product copy claims the opposite confidence: `docs/features.md` says the
  zip is read "entry by entry" and "each file in a batch is reported
  separately"; the remaining row-level silence is not mentioned. The old audit
  `B-CD-6` is still true.

#### Why it matters

An import report is the reader's only evidence that the archive is complete. A
malformed row in a 5,000-row JSON, or one bad entry in an X archive zip, works
exactly like a valid absence: the preview says "N posts", the import says "N
imported", and nothing tells the reader that one more existed. They may delete
the export, never notice, and later be unable to find the bookmark. This is not
data loss the app caused, but it is silent data loss the app could report.

#### Implementation plan

1. **Make the parser return a report.** Add a small `ParseReport { bookmarks:
   Vec<Bookmark>, skipped: Vec<SkippedRow> }` (or per-file counts plus a bounded
   sample of reasons) in `src/backend/src/ingestion/mod.rs`. `SkippedRow`
   carries a source label/index and a bounded reason. Keep
   `Ingester::parse_file` as a compatibility wrapper summing the bookmarks for
   the CLI and existing tests; add `parse_file_report`/`parse_content_report`.
2. **Thread the counts through zip and content parsing.** `parse_zip` merges
   per-entry reports; a malformed entry becomes a skipped count with the entry
   name. CSV/JSON parsers count the rows they already log. Distinguish a truly
   empty line (ignore) from a malformed row with content (count). Cap stored
   reason strings (for example 160 chars, no raw URLs/HTML) so an untrusted
   archive cannot flood the UI or the log.
3. **Expose them in `ImportPreview` and `ImportFileResult`.** Add
   `skipped: usize` (serde default) and optionally a bounded `skipped_detail`
   or `skipped_samples`. `ImportBatchSummary` derives totals. The preview and
   commit paths both use the same report, so counts agree (the duplicate
   accounting fix followed the same principle).
4. **Surface in the import route.** A file row shows `N posts · M skipped` only
   when M > 0; the done summary says `N imported, M skipped`; a skipped detail
   can list the first few reasons. Keep zero skipped completely silent so
   normal imports stay clean. Copy additions belong in `docs/design/COPY.md`
   and the import route copy budget.
5. **Tests and fuzz.** Add fixtures for a JSON array with a malformed row, a zip
   with good + malformed entries, and a CSV with a bad row, asserting the counts
   and that the good rows still import. Extend the existing fuzz target's
   invariants if practical.
6. **CLI parity.** `eterea-cli ingest` should print the skipped count too, or at
   least not claim a total that hides it.

#### Acceptance criteria

- A JSON fixture with 2 good rows and 1 malformed row previews as 2 posts and 1
  skipped; the commit summary repeats the count and the good rows are inserted.
- A zip with 2 good entries and 1 malformed entry reports the skipped entry
  without aborting; a zip of only empty/unrelated entries keeps the current
  "no bookmarks" error.
- A CSV with one malformed row counts it; blank trailing lines do not count.
- A batch reports per-file skipped counts; preview and commit agree.
- Fuzz seeds still parse without panics; skipped reasons are bounded and contain
  no raw untrusted body text beyond the cap.
- The zero-skip path changes no existing copy or golden.

#### Risks and dependencies

- Parser API churn: `parse_file` is used by the CLI, app services and many unit
  tests. Keep the old wrapper to limit the diff; migrate incrementally.
- Some parser "errors" are expected for non-bookmark entries inside a zip
  (likes, DMs). The zip importer already ignores most entries by extension and
  parses `.js/.json/.csv` only; reporting those as skipped is correct, but the
  wording should distinguish "an entry could not be parsed" from "an entry had
  no bookmarks". Do not turn normal archive noise into alarming counts.
- Prune/round-trip semantics: skipped rows were never in the archive, so no
  export or history change is needed; this is reporting only.

---

### 7. Let notes be browsed, not just written

**Priority: P2 · Confidence: high · Effort: S–M**

#### Current-state evidence

- Notes are a first-class stored field: `Bookmark.note_text`, schema column
  (`src/backend/src/storage/schema.rs:9`), FTS column (`:123`), editor at
  `src/desktop/src/app.rs:5599`, detail render at `:11694-11705`, and `note:`
  in the search syntax (`src/backend/src/search/query_syntax.rs:10-13`). They
  round-trip through CSV/JSON (`docs/features.md`).
- The composable filter has no note facet: `FilterSpec` has query, tags,
  author, dates, favorites, unread and media only
  (`src/app/src/types.rs:38-55`), and the feed filter bar's presets are
  favorites, unread and media (`src/desktop/src/app.rs:6355-6395`). The palette
  has only `edit note` (`:183`); there is no `notes` command.
- Notes render only in the detail view (`src/desktop/src/app.rs:11694-11705`),
  not in feed rows. There is no list of annotated posts and no way to type a
  bare `note:` to mean "has a note" — the syntax requires a value.
- The search syntax is powerful but is not surfaced in the shell;
  `note:` lives in `query_syntax.rs` docs and the feature list. A reader who
  wrote forty notes is expected to remember either the posts or the syntax.

#### Why it matters

Private notes are the only content the reader creates inside the app, and the
product already indexes and exports them. Without a browse path they are
write-only: the only way back is opening the right post or knowing an
undocumented field prefix. Turning notes into a filterable, readable list is a
small change on top of paid-for storage and FTS. It also composes naturally with
the saved-search and filter work already shipped.

#### Implementation plan

1. **Add the facet.** Add `has_note: Option<bool>` (or `bool`) to
   `FilterSpec` (`src/app/src/types.rs`) and `BookmarkQuery`
   (`src/backend/src/storage/query.rs`), update `is_empty`/`is_filtered` and
   `FilterSpec::to_query` (`src/app/src/types.rs:70-90`). Use `#[serde(default)]`
   so existing saved searches in `app_metadata` remain valid.
2. **Add the SQL predicate.** In `src/backend/src/storage/filtered_queries.rs`
   (the shared predicate builder, near `has_media`), emit
   `b.note_text IS NOT NULL AND TRIM(b.note_text) <> ''`. This is cheap and
   does not touch FTS. Ensure the total/page queries both use the predicate.
3. **Expose the facet.** Add a `notes` preset chip to the feed filter bar next
   to favorites/unread/media, and a `notes` palette command. Because the filter
   is composable, it should compose with tags/author/date/query and be saveable.
4. **Make the list readable.** When the notes facet is active (or always in the
   feed? choose deliberately), render a bounded excerpt of the note under the
   post body in the feed view, using the same quiet style as detail. Truncate
   long notes with the existing copy rules; do not add a new column or chrome.
   The minimum acceptance is that the list is useful without opening every post.
5. **Copy/SPEC.** Update `docs/design/SPEC.md` filter bar and feed description,
   `docs/design/COPY.md` if new strings are needed, and `docs/features.md`.
   `no notes` should be the empty state for this filter; check the existing
   `no matches` handling.
6. **Tests and harness.** Backend test: rows with `None`, empty, whitespace-only
   and non-empty notes — only the last appears. Tests for `FilterSpec` serde
   round-trip with and without `has_note`; saved search survival. Add a UI
   matrix scene/route or filter script with a seeded note and assert the facet
   and excerpt. Exports remain unchanged.

#### Acceptance criteria

- A `notes` chip/palette command filters to posts with a non-empty note; empty
  and whitespace-only notes are excluded.
- The filter composes with tags, author, date and query; the active-filter
  chips and `save view`/saved searches preserve it.
- Feed rows under the notes filter show a bounded note excerpt, and detail is
  unchanged.
- The empty state says `no notes` (not `no matches` or an empty archive) and
  reads correctly at 960 px.
- Old saved searches load without error after the new field is added.
- A headless capture covers the notes filter with a fixture.

#### Risks and dependencies

- `BookmarkQuery` has many struct-literal construction sites; most use
  `..Default::default()`, but `FilterSpec::to_query` and tests must be updated.
  This is mechanical but touches app, backend, desktop and tests.
- **This facet makes Recommendation 5 more visible:** once note edits can
  remove a row from a notes-filtered feed, the offset-paging skip applies to
  notes too. Land the paging fix together, or make the notes view reload from
  the top on note saves.
- The filter bar at the 960 px minimum already wraps; adding a chip needs a
  layout check (the existing flex-wrap makes this likely safe, but verify).
- Do not expose note contents in exports/CLI beyond what already exists; this is
  a local view.

---

## 4. Considered, not recommended in this pass

These were checked and are either already covered, lower-value, or a different
workstream:

- **Reader position persistence / "continue reading" (last route, selection,
  scroll).** `settings.json` currently stores no reading position
  (`src/desktop/src/settings.rs:33-46`), so every launch starts at the newest
  feed. The unread queue (`cmd-n`) already gives a resume path, and persisting
  a valid post id plus scroll anchor is a small feature that can follow the
  notes/paging work. Not a top-seven because the current queue covers the
  primary daily workflow and the failure is mild.
- **Saved-quote navigation and "quoted by" backlinks.** `QuotedTweet` carries
  `tweet_url` (`src/backend/src/models/quote.rs:18`) and `quoted_tweets` is
  indexed by URL (`src/backend/src/storage/schema.rs:172`), so opening a saved
  quoted post or listing backlinks is feasible. It needs a new detail section
  and a design decision about quote-card click semantics (SPEC currently says
  the quote card opens the current post); it is a natural follow-up after the
  reading-contract work, not a claim of broken current behavior.
- **Panic containment in the store/media workers.** No `catch_unwind` exists,
  but the release profile sets `panic = "abort"` (`Cargo.toml`, release
  profile), so containment requires a deliberate profile change. This belongs
  in the reliability/bug pass, not a product research recommendation.
- **`StoreHandle::shutdown` never called from `main`.** Confirmed absent, but
  the actor commits writes before replying and this is a bug-audit item; it is
  not a reading or discovery improvement.
- **A key-sheet generated from the keymap, `g g`/`G`, responsive marginalia.**
  The SPEC records these as tracked follow-ups. They are small polish items; the
  current tree implements `g g`/`G` per `docs/features.md`, and the key sheet is
  still hand-maintained (`src/ui-model/src/lib.rs:54` is unused). Worth a
  cleanup pass, below the user-facing recommendations above.
- **In-app vault prefill as a separate item.** Folded into Recommendation 1's
  phase two; the media pass and the vault pass share the same worker and the
  same missing "prepare the archive" affordance.
- **Tag hierarchy, collections, multi-account, server mode, live X sync, signed
  installers.** The last four are explicitly deferred in
  `docs/architecture.md:41-43`; hierarchy/collections are larger product
  design work and not supported by the current single-tag model.

---

## 5. Verification notes and limits

- Every file:line claim above was read in the current tree. I did not edit any
  application file. The default-built CLI in `target/debug/eterea-cli` confirms
  the feature gate empirically: its usage lists `media-vault` and
  `media-thumbs`, but no `media-index`, `embedding-index`, `media-embed` or
  `model-install`; invoking `media-index` falls through to the usage text.
- The UI matrix count was derived from `verification/ui/matrix.json`
  (15 scenes × 3 sizes × 2 themes + 9 routes × 2 themes + 2 route-set × 2
  themes + 18 script cases → 24 script captures = 136 captures), which matches
  `docs/verification/ui-harness.md:77` and contradicts the 128 figure in
  `docs/operations/release-readiness.md:23`.
- The only gallery capture in the matrix expects `no saved media` with a fixture
  carrying eight media rows. That is the clearest static proof that the matrix
  was not covering a populated wall. A read-only ingest of the fixture into a
  temp archive (default CLI) produced 8 media rows, 0 `media_analysis` rows and
  8 `media_palette_queue` rows, confirming the queue is fed but never drained.
- I did not run the ONNX-dependent semantic tests (they are `#[ignore]` without
  model files) or a live network fetch. The semantic findings are from code and
  the design document's own measurements; the shipped-index measurements are
  quoted from `docs/design/semantic-search.md`, not re-run here.
- The current working tree includes CI/doc cleanup changes and this brief treats
  that CI shape as the baseline; it adds gates on top of it.

---

## 6. Suggested order for the next pass

1. **R1 (gallery + offline preparation) first**, because it is a visible dead
   feature in every default build and the palette pass is model-free.
2. **R2 + R3 together**: build the index, then make its results trustworthy.
   R3's filter-aware predicates and totals share code with R5.
3. **R5 (paging) with R7 (notes facet)** so the new filter does not inherit the
   offset-skip bug.
4. **R6 (import report)** as a contained trust fix.
5. **R4 (CI gates)** alongside the first PR that touches semantic/UI code, so
   the new work is covered from the first merge.

---

## 7. Source index

### Current-tree evidence

- `src/backend/src/main.rs:80-106` (semantic-gated CLI dispatch),
  `:1117-1132` (`document_text`), `:1316-1320` (`media_index` gate/function)
- `src/backend/src/storage/semantic.rs:1-13`, `:60-108`
- `src/backend/src/storage/media_index.rs:122-199`, `:456`
- `src/backend/src/storage/schema.rs:322-344`, `:380-398`, `:121-130`
- `src/backend/src/storage/filtered_queries.rs:118`, `:186`, `:202-216`
- `src/backend/src/ingestion/mod.rs:65-114`; `json_parser.rs:66-72`;
  `csv_parser.rs:97`, `:220`; `export_parser.rs:114`
- `src/app/src/services/app/semantic.rs:360-459`; `:468-476`;
  `src/app/src/services/app/import.rs:137`
- `src/app/src/types.rs:38-55`, `:162-202`
- `src/desktop/src/app.rs:157-197`, `:1179-1190`, `:3867-3875`,
  `:4349-4351`, `:5567`, `:5802-5814`, `:6059-6080`, `:6355-6395`,
  `:7093`, `:10605-10665`, `:11694-11705`
- `src/desktop/src/images.rs:452-463` (transient retry context)
- `src/desktop/src/settings.rs:1-43`
- `src/desktop/src/theme.rs:87`
- `verification/ui/matrix.json:36-45`, `:734-739`
- `verification/ui/fixtures/x-api-v2-demo.json` (`includes.media` = 8)
- `.github/workflows/ci.yml:48-61`; `flake.nix:119-130`
- `scripts/package-linux-release.sh:133-134`, `:352`; `README.md:68-70`
- `docs/design/colour-gallery.md:15-18`, `:182-183`
- `docs/design/semantic-search.md:132-134`, `:176-195`
- `docs/verification/ui-harness.md:77`;
  `docs/operations/release-readiness.md:23`

### External prior art already cited by the design docs

- `docs/design/semantic-search.md:32-56` — Xray and index-n2, used there as
  prior art for on-device embeddings, the `emb:` operator, minimum-similarity
  filtering, and a rebuildable derived-data directory:
  <https://github.com/alexeyalbert/Xray>,
  <https://github.com/refractionweb/index-n2>.
  This brief does not rely on any external claim beyond that document; the
  code and the design's measurements are the primary evidence.
