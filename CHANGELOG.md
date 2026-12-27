# Changelog

All notable changes to eterea are recorded here. This project follows a
human-readable changelog and keeps release notes honest about the evidence that
has actually been captured.

## Unreleased

- The Nix package now builds the optional semantic search feature by default:
  `nix build .#default` (or the profile entry) includes the ONNX embedder, the
  CLI embedding commands and the desktop palette toggle, with ONNX Runtime 1.31
  pinned as a fixed-output derivation. `nix build .#minimal` keeps the previous
  feature-off package. Model files remain external; plain `cargo` builds are
  still feature-off unless `--features semantic` is passed.
- Semantic queries in the desktop service now reuse a cached vector matrix.
  The decoded 36 MB matrix is loaded on the first query and reloaded only when
  the stored index fingerprint (row count and newest write) changes, so the
  second query in a process measured 47.6 ms against 956.7 ms for the first
  (which includes model and matrix load). The CLI still reloads per process,
  which keeps a single `semantic-search` near 190 ms. The ranking helper moved
  into the pure logic crate with tests for malformed rows.
- Optional semantic search now has its runtime. Building with `--features
  semantic` compiles the int4 ONNX text tower of EmbeddingGemma 2 through ONNX
  Runtime (`src/backend/src/semantic_model.rs`: 768 dimensions, task prefixes,
  empty modality inputs), `eterea-cli embedding-index` fills the queue, and
  `eterea-cli semantic-search` embeds a query and prints the fused ranking. The
  desktop shell built with the feature gains a `semantic search` palette toggle
  that switches text queries to hybrid ranking; a feed with other filters keeps
  the keyword path. The fusion weights the vector side 2:1 over the relaxed
  keyword side, because two common words could otherwise outrank a good
  semantic neighbour. Measured on the 11,813-post archive: full indexing
  25 min 33 s at batch 16 (batch 8 measured 9.3 posts/s on a sample, which is
  the CLI default), and a semantic query about 190 ms, mostly reloading vectors
  from SQLite; caching the matrix is the next optimisation. Model files are not
  downloaded automatically: `docs/development.md` has the paths and
  `ETEREA_EMBED_MODEL`/`ETEREA_EMBED_TOKENIZER`, and
  `docs/design/semantic-search.md` has the measurements. Default builds are
  unchanged and do not compile ONNX Runtime.
- The archive schema is now v11. Schema v9 added the storage half of the
  optional semantic index: `post_embeddings` holds one vector per bookmark keyed by model name,
  `embedding_queue` is kept fed by triggers on bookmark and quoted-post text,
  and opening an existing archive queues its bookmarks once while leaving posts
  that already carry a vector out. `Database` can store, load and rank vectors
  and fuse that ranking with FTS5 through reciprocal rank fusion. `eterea-cli`
  exposes the path end to end (`embedding-status`, `embedding-import`,
  `embedding-search`, `hybrid-search`) against `ETEREA_DB`, so precomputed
  vectors can be tried on an archive copy: 11,813 256d vectors import in 3.6 s,
  a release hybrid search takes 17.9 ms. No model runtime or desktop surface
  ships yet; the embedder that fills the queue is the next step, and the design
  and measurements are in `docs/design/semantic-search.md`.
- Schema v10 adds the media index: `media_analysis`, `media_embeddings`,
  `media_palette_queue` and `media_embedding_queue` cover palette/hue analysis
  for the colour gallery and optional image embeddings, keyed to the media row
  rather than the cache path. Triggers feed both queues for new media and URL
  updates, and opening an older archive queues every existing media row once.
- Schema v11 adds `tags.name_key`, backfilled with Unicode-lowercase keys and
  indexed uniquely after merging pre-existing case-duplicate tags and their
  links, colours and FTS text. Tag identity no longer depends on SQLite's
  ASCII-only `NOCASE`, so Unicode-cased tag spellings cannot split or fake a
  mutation.
- A `release-fast` profile now exists for local performance checks. It inherits
  the shipped `release` settings and swaps fat LTO and one codegen unit for thin
  LTO and sixteen, which took a cold desktop build from 5 min 44 s to 1 min 42 s
  and an app-file rebuild from 2 min 43 s to 36 s on the development host, for a
  36 MiB instead of 28 MiB stripped binary. A headless demo capture is
  byte-identical to the `release` capture and the frame figures are within noise
  (p50 11.54 vs 11.05 ms). The release profile still ships. Measurements are in
  `docs/performance.md`.
- The search field now accepts a small additive query syntax, learned from
  readers of similar local archives: `"a phrase"` matches phrase occurrences,
  `-term` excludes, `OR` (or `|`) matches either side, and `field:value`
  restricts a term to one indexed column (`text:`/`body:`, `note:`, `author:`
  for handle or display name, `tag:`, `quote:`, `alt:`, `link:`/`url:`). Bare
  terms stay prefix matches, but recall no longer requires every word: common
  English stopwords are dropped when a content term remains, and a query of
  three or more bare terms matches a post that misses one of them, with full
  matches ranked first. Two-word queries still require both terms, and quoted
  phrases and field filters are always required; an unknown prefix such as
  `12:30` stays a literal term instead of becoming a syntax error. On the live
  archive this took the ten natural-language probe queries from four with
  results to eight (for example `Rust memory safety` now finds nine Rust memory
  posts instead of none). The translation lives in
  `src/backend/src/search/query_syntax.rs` with unit tests for the generated
  FTS5 expression and integration tests that run it against a real index
  (phrases, OR, exclusions, column filters, author field spanning handle and
  name, stopword and partial-match recall).
- Build space is now bounded instead of growing with every configuration that
  has ever been built. The workspace adopts
  [cargo-gc](https://github.com/leostera/cargo-gc) (`.cargo/config.toml`:
  `keep = 4`, `max-size = 12G` per profile) and `scripts/buildspace.sh` to
  report, preview and reclaim it. On the development host the accumulated
  `target/` was 20.7 GiB for a project whose clean debug and release build is
  5.2 GiB; the first collection passes removed 3.1 GiB of attributable stale
  units and one `cargo clean` plus rebuild compacted the rest. A clean debug
  build takes 2 min 01 s, a clean release build 5 min 44 s, an app-file rebuild
  1.8-2.5 s, and `target/` stays at 5.2-5.3 GiB across repeated builds. The
  no-op overhead of the wrapper is about 20 ms. Measurements and reproduce
  commands are in `docs/performance.md`.
- The single-instance guard now takes an OS advisory lock instead of trusting
  a pid file, so a lock left by a crash, an OOM kill or a reused pid no longer
  refuses to start with "eterea is already running" when no eterea is running.
  A stale file is reclaimed and rewritten; a second window while a real
  instance holds the lock is still refused. Covered by unit tests and by
  headless smoke checks for a stale pid, a live holder and release-after-exit.
- Media and long-list memory is now bounded without changing the reading
  surface. Decoded images live in a byte-budgeted LRU cache (default 192 MiB,
  evicting off-screen images and dropping their request bookkeeping), are
  requested only for the rows and lightbox the view actually shows, and static
  JPEG/PNG/WebP photos are decoded at their drawn size (aspect-aware for
  crop-to-fill tiles; the lightbox asks for original pixels only when zoomed
  past fit). Animated GIF/WebP/APNG stay encoded for Rune's decoder. The feed,
  authors and topics lists are virtualised, so a deep scroll lays out mounted
  rows only, and detail→back keeps its anchored position. Release-build
  measurements on the reference host (`docs/performance.md`): archive
  auto-media first screen RSS 436 → 271 MiB, decoded-image cache capped at
  191.8 MiB with 987 evictions under the stress rows, a 5,000-row demo feed
  within 1.3% of the 8-row demo RSS, the decoded-image cache clears to zero (265 MiB process RSS on the measured stress row), headless
  frame p50 11.12 → 9.43 ms and deep-scroll layout nodes 1887 → 284.
  The 130-case UI harness keeps 130/130 identical images; tree goldens were
  refreshed because virtualised lists expose mounted rows (not off-screen
  rows) to the accessibility tree.
- Video playback now stops cleanly when the video's surface is left: mouse back
  or Esc out of detail, closing or paging the lightbox, switching posts, filters
  or routes no longer leaves a paused player, its sound and a stale frame behind
  on the feed. Audio restarts at the same offset as the picture after
  pause/resume, unmute and loops: a loop resets the player timeline, so the old
  scrub offset no longer pushes sound ahead of the picture. Deterministic
  fake-`ffplay` tests cover the resume and loop offsets, and shell state tests
  cover the stop-on-leave paths. Harness: 130/130 strict (tree 129/130;
  feed-return is pixel-only), goldens unchanged; `cargo test --workspace` green.
- Metadata repair now remembers what it has already checked: schema v8 adds a
  per-post `metadata_checked` flag that the opt-in `repair media` pass sets once
  it has fetched a post's payload (including text-only posts the embed payload
  has no media for) or learned the post is gone, and only unchecked posts with no
  media are queued next time. Transient transport or mapping failures leave the
  flag clear so they are retried, known-gone posts are not re-fetched until an
  availability success clears them, and an empty queue now reports "nothing to
  repair" instead of showing a full progress bar again. Existing archives get one
  catch-up pass after the migration.
- Deleting posts now updates the graph and calendar immediately instead of
  leaving the old snapshots on screen until the next launch. Every delete, bulk
  delete, undo, import, trash restore and tag edit drops the cached tag-graph and
  calendar month/year data and reloads whichever of the two screens is visible;
  the graph only lists tags that still tag at least one saved post, so a tag
  left unlinked by a delete no longer renders as a node. Superseded
  graph/calendar responses also stop leaking the pending-view counter. A
  service-level test deletes a fixture post and checks the fresh graph and
  calendar aggregates; two scripted captures (delete-then-graph,
  delete-then-calendar) prove the refresh. Harness: 130/130 strict (tree 129/130;
  feed-return is pixel-only).
- Lightbox: a mono `n / m` count, clickable side zones plus mouse back/forward
  paging, and wheel/`+`/`-`/`0` zoom between fit and 3× (zoom resets when paging
  or closing), plus video scrubbing with `,`/`.` (±5 s, decoder restarts at the
  offset) and a live position/duration readout while a video plays.
- Graph hit testing: dots are drawn in one canvas batch and hover/click use a
  spatial hit test against the same projection, replacing per-node hit elements
  (labels stay text). Video scrubbing gets a draggable timeline that previews the
  target and seeks once on release, alongside the live position/duration.
- Graph finish: the layout builds 1,200 tags through a co-occurrence query
  restricted to the selected node set (no archive-wide pair scan), labels skip
  anchors that would collide, and `/` opens a tag filter that dims non-matching
  nodes (enter commits, esc clears); a synthetic 1,200-tag benchmark test covers
  the data-layer cap (2.1s in debug, layout included).
- Media reliability: feed/detail rows request media from `on_visible` instead of
  loading every post on the page; interrupted video downloads keep the partial
  file and resume with an HTTP `Range` request (three attempts, clean restart if
  the server ignores the range, content-range total verified before promotion),
  and video failures keep surfacing through the status line. Tests cover the
  resume offset sequence and content-range parsing.
- Search highlighting: when a text query is active, matching terms in feed and
  detail bodies get a pale lavender mark (ASCII-insensitive, up to 40 spans).
- Trash browser and restore safeguard: `trash` lists the newest recoverable
  deletes with author, preview and date, Enter/restore reinstates one, `e` twice
  empties the trash, and restoring a backup now opens a confirmation panel
  (Settings also exposes restore next to backup/integrity). Rotating automatic
  copies continue to be taken on every launch.
- Saved searches and composable filters: the feed filter is now a composable
  spec (query, tags, author, date range, read, favorite, media), shown as a chip
  line with per-facet removal; named combinations save to `app_metadata` via
  `save search` and reopen from `saved searches` (apply or delete), and
  `add tag filter` composes tags. Backend bookmarks queries accept multiple
  tags (AND-composed) and are covered by composed-filter tests.
- Availability indication: schema v7 stores a per-bookmark `unavailable` flag
  set by the opt-in repair/`check availability` pass when X's embed payload is a
  tombstone (deleted tweet, protected author, deactivated account) and cleared
  when a later fetch succeeds; feed and detail show a quiet "no longer available
  on x" line (detail also explains deleted/protected/account gone).
- Tag management: `rename tag` (+ autocomplete, merging into an existing tag),
  `prune tags` for unused tags, and a per-tag colour reset that deletes the
  stored override; renaming carries the persisted colour to the new name and
  keeps the FTS tag document in sync.
- Reading queue: `cmd-n` / `next unread` opens the next unread post and marks
  the current one read, falling back to the unread filter when the current view
  has no unread posts left.
- Private notes: `n` / `edit note` opens a per-post note editor (save with the
  button or cmd-enter, clear to remove); notes render under the post body in
  detail, are searchable through FTS, and already round-trip through CSV/JSON
  exports.
- Search index coverage (schema v5): quoted-post text, media alt text and
  expanded link targets are indexed alongside the body, with the document table
  and FTS postings rebuilt during migration and refreshed when a duplicate
  import enriches an existing row with a quote, media or links.
- Import honesty: X archive `.zip` files are imported directly (entries are
  parsed individually, malformed ones skipped), imports report real progress
  (`reading files n/m · rows`, then `saving posts`), `esc` cancels cooperatively
  before anything is written and reports the cancellation, per-file parse
  failures no longer abort the batch and are listed in preview and summary, and
  the preview duplicate count now matches the commit exactly (existing URLs and
  ids intersected with intra-file and intra-batch repeats).
- Polish: `g g`/`G` top/end of feed, a visible `filtered: …` line with a
  `clear` action, persisted window size/position, a single-instance guard,
  atomic `settings.json` writes with status on failure, a Settings safety
  section (database path, backup count + actions, ffmpeg/ffplay availability,
  source link), transient media failures retried twice before being marked
  unavailable (plus a `retry media` command), and a contrast-gated muted colour
  (4.67:1 on light).
- Search results for a text query are now ordered by FTS `bm25` relevance rather
  than recency, while filters keep their usual order. Page totals are counted
  separately, so a page scrolled past the last result reports the real total
  instead of zero.
- Recoverable deletes: single and bulk deletes snapshot the post into a 200-entry
  trash inside the same transaction (new schema v4 table with a pre-migration
  backup), `restore last deleted` restores the newest entry, and repeated `u`
  keeps walking the undo journal.
- Data safety: a consistent pre-migration copy is written on every open of an
  existing archive (newest five kept), `backup now`/`list backups`/`restore
  backup`/`check integrity` are palette commands, restores validate the copy's
  integrity and schema version first and swap it in through SQLite's online
  backup API, and old copies are migrated forward on restore.
- The graph now uses the whole content area instead of a fixed 720px square:
  wheel/pinch zoom and pan are clamped so the constellation cannot be cropped,
  `0`/double-press fit it, and the deterministic layout is force-directed rather
  than a plain circle, scaled to the field's aspect ratio. Up to 1,200 tags and
  6,000 edges are supported; labels are level-of-detail (140 tags label
  everything, larger graphs label the 36 most-saved plus the focused tag).
- Reworked the calendar into a real browser: a header with month chevrons and a
  year-overview toggle, a selected-week accent rule with the week's data count,
  clickable per-day marks that open the post, keyboard week/month/year
  navigation (`←/→`, `↑/↓`, `[`/`]`, `y`, `t`, `Enter`), cached months and a
  twelve-plate year overview whose dot shading shows saved-post density.
- Returning from a post now restores the feed exactly where it was: the opened
  post is remembered as a layout anchor (or the raw scroll offset when the
  selection was off screen), so `esc`/mouse-back land on the same spot even
  after avatars or media finish loading. Returning to the cached feed no longer
  re-queries page 0.
- Added an opt-in `repair media` palette command: rows imported without media
  are filled from X's public embed payload (media and video variants, quoted
  post with its carousel, expanded links, hashtags, current author name and
  avatar) and merged into the existing row without touching read/favorite
  state. The footer shows a slim progress bar with `visited/total` and a
  `cancel` action (also `cancel repair` in the palette); `esc` stays normal
  navigation. The pass is paced, resumable and skips deleted/protected posts;
  media bytes are cached lazily, not pre-downloaded.
- Duplicate imports now enrich an existing post instead of skipping it: a richer
  export can backfill media, quotes, links, tags and refreshed author
  name/avatar for tweets that were first imported from a text-only CSV, without
  touching read or favorite state or creating a second row.
- Avatars are resolved per account, not per archived row: the newest known
  portrait is shown on every post of that handle, with older renditions tried as
  fallbacks when X has deleted the current URL (404) or a mirror expires.
  Directory rows use the newest post's name and portrait too.
- The selection rule is a short pale accent bar in the rail gap, aligned with
  the byline, instead of a full-height ink bar.
- Clicking a post selects the post under the pointer before opening, tagging,
  loading media or opening the lightbox; it no longer opens the previously
  selected post.
- Image fetches also accept `application/octet-stream` / `binary/octet-stream`
  bodies (some avatar mirrors label JPEGs that way); the decoder remains the
  validator.
- Fixed the reading surface: the feed now carries its 64px post rhythm (same-day
  posts no longer touch), pages the next 48 posts in as you reach the bottom,
  and drops replies from superseded searches so a stale page cannot replace a
  newer filter.
- Made search discoverable: a `search` header item opens the same field as `/`,
  the field shows its `search` placeholder and a `searchbox` role, and results
  page through the whole matching archive instead of one fixed page.
- Redesigned authors and topics: a filter row with a live directory filter
  (`/`), larger two-line author rows with avatars, `#tag` topic rows, hover and
  selection states, loading rows and honest empty states.
- Added a minimizable shortcut tooltip: the footer `keys` hint opens a clean,
  scrimless key sheet anchored bottom right; `esc` or a press outside folds it.
  Corrected the sheet's read/unread row and documented mouse back/forward.
- Added mouse back/forward navigation with a route stack, and fixed status-line
  lifetimes so feed errors stay visible for their full two seconds.
- Fixed the media request path to retry bounded-queue overflows instead of
  blacklisting keys for the session, and clearing the cache now resets slots.
- Added a rendered desktop architecture figure and rewrote the README around
  the current import, library, and service boundary.
- Switched the development shell to `devenv.nix` and removed the duplicate
  flake dev shell and `shell.nix`.
- Reduced the release binary and import path: narrowed shell features, removed
  unused regex and tokio dependencies, cached tag IDs, and made imports run in
  one transaction.
- UI pass: lifted muted-text contrast, kept dates and tags on one line,
  reported loaded counts in the status line, opened details with Enter,
  expanded the dashboard with favorites and timeline panels, and added
  keyboard layout commands.
- Keep release notes aligned with the local-first privacy model documented in
  [release readiness](docs/operations/release-readiness.md).

## 0.1.0 production-candidate

Initial production-candidate desktop release surface.

- Local-first X/Twitter bookmark archive with CSV, JSON, and X archive import
  paths.
- Dry-run import preview before committed writes.
- SQLite-backed library, favorites, search, author/topic directories, detail
  routes, and table, tree, dashboard, graph, and calendar views.
- Rune desktop shell with persisted appearance settings and automatic media
  previews for the visible archive.
- devenv-based verification path documented in [development](docs/development.md).

Known release follow-ups remain tracked in
[release readiness](docs/operations/release-readiness.md), including live desktop
screenshot/timing, installer/signing, and release-grade performance evidence.
