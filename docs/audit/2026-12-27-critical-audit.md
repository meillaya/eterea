# Critical audit and remediation

Date: 2026-12-27. Scope: the whole current tree (`src`, `scripts`, docs,
workflows, release wiring). Status: **all findings from this audit remediated
in the working tree; remaining limits are listed below.**

## Method

Six parallel workstreams ran first:

| Workstream | Scope |
| --- | --- |
| Backend data | ingestion, dates, migrations, backup/trash/history/undo, FTS, tags, semantic/media queues, CLI |
| App services | `AppServices`, the store actor, imports, paging, history/trash, suggestions |
| Media | URL policy, HTTP/range/resume, caches/vault, image decode, video download/playback, syndication |
| Desktop | routes, input/focus, state invalidation, settings, geometry, accessibility, UI model |
| Docs/release | README/docs claims, release workflow, workflow/doc checks, packaging |
| Research | product and engineering priorities against the shipped feature set |

Every candidate from the 2026-11-17 and 2026-12-01 audits was re-checked against
the current code before being carried forward. Two waves of scoped remediation
workstreams then landed fixes with regression tests. Raw workstream reports are
workspace-local under `.work/audit/2026-12-27-critical/`. The full research
brief is published as
[`2026-12-27-research-brief.md`](2026-12-27-research-brief.md).

## Remediated in this pass

| Area | Finding | Severity | Fix |
| --- | --- | --- | --- |
| Desktop | Settings trash `empty` deleted the whole trash on one click | P0 | First press arms; second press empties; state resets on leave/dismiss; Trash overlay also ignores key auto-repeat |
| Import | Advertised X archive `.zip` imports were rejected by every desktop allowlist and silently ignored | P1 | `zip` accepted by picker, preview filter and both drop targets; unsupported selections report an error |
| Import | Batch preview ignored cross-file duplicates while the commit counted them | P2 | Shared ordered batch duplicate accounting for preview and commit |
| Backup | Restoring a backup did not snapshot the live archive first | P1 | `restore_backup` snapshots first, stages the selected source when retention could prune it, and aborts if the snapshot fails |
| Backup | Automatic rotation deleted manual backups | P2 | Manual copies use `manual-*.db`; automatic pruning only removes `bookmarks-*.db` |
| Trash/history | Undo of a delete left the trash row and blocked `restore last deleted` | P2 | Undo removes the matching trash row in the same transaction |
| Search | `"`, `AND`, `OR` compiled to an empty FTS5 `MATCH` and raised a SQL error | P2 | Empty translations skip the FTS condition/ranking at every query path |
| Tags | Tag curation left the cached stats snapshot stale and did not requeue semantic embeddings | P2 | Tag rename/prune/bridge refresh stats and enqueue affected posts; tag edits and undo requeue changed posts |
| Semantic | Semantic search fused only the page window and reported that as the total, hiding page 2+ | P1 | Fusion runs over the full bounded candidate union; total is independent of `limit`/`offset`, then the page is sliced |
| Store | Delete and bulk delete/tag/read replies did not arm the poll wake, leaving the UI stale | P2 | Those requests now increment the pending counter and matching responses decrement it |
| Media | Syndication requests now need id-derived signature parameters and `Origin`; repair/availability got 403 for every post | P1 | Added the signature query parameters, `Origin: https://platform.twitter.com`, JS-compatible token conversion, and request-shape/403 tests |
| Media | “Resumable” video downloads deleted the partial and restarted at byte 0 | P2 | Retry ownership is single-layer; retryable failures preserve the partial; video budget scales with byte cap instead of a fixed 20 s whole-exchange cap |
| Media | Cancelling a shared video download failed live followers | P2 | A live follower re-elects as leader and downloads instead of inheriting the leader's `Cancelled` |
| Media | Thumbnail/index decoders skipped the shared decode limits | P2 | Shared dimension/allocation limits and output-budget checks applied; AVIF is sniffed/estimated and explicitly falls back |
| Desktop | Gallery → detail → keyboard Esc replaced the feed with a one-post list | P1 | Detail navigation uses the shared back path; the feed snapshot is backed up and restored |
| Desktop | Text-entry overlays opened unfocused and focused tag fields swallowed the first Esc | P1 | Openers focus their field; input Escape closes the top overlay once |
| Desktop | Feed refresh while Detail was open rebound the post by index; Settings never reloaded after invalidation | P1 | Detail is tracked by bookmark id and refreshed if absent from the new page; Settings reloads stats/backups |
| Release | Draft release wrote nested artifacts that the upload, release and smoke steps never read | P1 | One flat `release-artifacts/` layout across assembly, upload, release assets and smoke extraction; validator checks producers |
| Release/docs | Workflow-validator self-test failed on a stale anchor; doc/workflow checks were not in CI | P2 | Fixture updated; CI job runs the validator, its test and doc-link checker |
| Docs | Privacy docs named `repair media` as the only post-import metadata pass; `check availability` also fetches the embed payload | P2 | README, architecture and design SPEC name both opt-in passes |
| Docs | UI-matrix and schema-version evidence was stale | P2/P3 | Counts/evidence corrected; architecture records schema v11 and the v9/v10/v11 migrations; CHANGELOG updated |

## Residual findings closed in the second pass

* **Backend/data.** Malformed rows and zip entries now produce bounded
  `ParseReport`/`SkippedRow` outcomes and are surfaced through preview and
  summary (also in the CLI). `bulk_set_read` counts only changed rows; schema
  v11 adds a Unicode tag key and merges legacy case-duplicate tags;
  `MediaType::from_url` uses parsed extensions/known hosts; directory and tag
  filters escape `%`/`_`; the schema-version check runs before mutating
  PRAGMAs and the `has_media` backfill is one-shot; orphan tag colours and
  zero-use directory rows are handled; failed exports remove their temp file;
  `media-index`/`media-embed` read the vault first and persist fetched bytes;
  `restore_trash` commits on success.
* **App/store.** Feed/SemanticFeed commands coalesce latest-wins and other
  commands use a bounded queue; the actor JoinHandle is shared and joinable,
  with a close hook from the desktop; dispatch panic containment emits typed
  errors, rejects queued work, stops the actor and exposes a stopped state;
  clones share one response stream; cancelled import summaries count files
  once with truthful duplicate counts; trash restores return a typed
  `Restored`/`AlreadyPresent`/`NotFound` outcome and undo exposes skipped
  counts.
* **Media.** Images are validated before vault/cache promotion and poisoned
  legacy entries are evicted on read; videos get structural MP4 validation and
  decode-failure invalidation; cache/thumbnail temp files are swept and
  validated; cache-open failure degrades to cache-disabled while the vault
  still works; the fallback video cache is private and reported; URL schemes
  are case-insensitive; environment proxies are explicitly disabled; `ffplay`
  gets `-nostdin` and the duration probe is bounded/tracked; worker panics
  clean pending ids in unwind builds; syndication requires X/Twitter hosts;
  the offline planner now plans quoted-video posters under both `Image` and
  `Poster` kinds.
* **Desktop/UI.** The lightbox fits the window with distinct side zones; the
  key sheet is generated from one shared table and scrolls at 960×640 (no
  clipping); calendar week gutter/rule clicks work; reduced motion covers all
  transitions; text scaling is 100/112/125 and only affects body text; muted
  text clears 4.5:1 on `band`; graph errors reach the status line; favourite
  replies match request ids; import has a cancel control/progress bar and
  reports skipped items only when nonzero; stale view replies release pending
  slots; cache/fallback failures are visible; text-only quote posts load their
  quote thumbnails; transient media retries use bounded backoff.
* **Docs/packaging.** README/RELEASE-LINUX/packager comments match the
  host-glibc defaults and desktop entry; the design SPEC records the shipped
  selection model.

## Remaining limits

* The semantic-feature build was compiled and tested using the workspace Cargo
  home (`.work/cargo-home`); the host's default `~/.cargo` registry cache is
  read-only, so commands that need fresh optional crates must set a writable
  `CARGO_HOME`.
* The release profile now uses `panic = "unwind"`, so store/media panic
  containment applies in shipped builds as well as tests.
* Image promotion validation is header/sniff-based; a corrupt payload with a
  valid image header can still be stored, but a later decode failure now
  invalidates it. Video validation is structural MP4-box based, not a payload
  digest; a decode failure invalidates the cached entry.
* A zip entry whose compressed bytes cannot be read is now counted as a skipped
  entry rather than aborting the archive.

## Research priorities

The research brief ranks the next pass around preparation that still requires
a terminal, semantic-trust gaps, and mutation safety:

1. **Bring media preparation in-app** — the gallery is empty in default builds
   until a CLI media-index pass runs; extract the model-free palette pass and add
   an in-app action/progress/cancel.
2. **Build the semantic index from the app** — text/image vectors are queued on
   import but only the CLI drains the queues; add guarded status, commands and
   workers.
3. **Make semantic results trustworthy** — add a similarity floor, keep facets
   inside fusion instead of silently falling back, report truthful totals, add
   provenance, and debounce input.
4. **Gate semantic builds and the UI matrix in CI** — the shipped Nix default
   compiles the semantic feature, while CI currently does not.
5. **Make feed paging mutation-safe** — keyset or snapshot pagination so marking
   read/favourite/tag changes cannot skip loaded rows.
6. **Report skipped import rows and zip entries** — make parser outcomes carry a
   rejected count and show it in preview/summary. (Shipped in the residual pass;
   keep the fixtures covered.)
7. **Let notes be browsed** — add a `has_note` composable filter, chip/palette
   entry and bounded note excerpt.

## Verification

Reference host, 2026-12-27:

```text
cargo fmt --all -- --check                         PASS
cargo test --workspace                             PASS (default features)
cargo clippy --workspace --all-targets -- -D warnings  PASS
CARGO_HOME=.work/cargo-home cargo test -p eterea-app --features semantic --lib   PASS (44 passed, 7 ignored)
CARGO_HOME=.work/cargo-home cargo test -p eterea-core --features semantic --lib  PASS (190 passed, 3 ignored)
CARGO_HOME=.work/cargo-home cargo check -p eterea-desktop --features semantic    PASS
CARGO_HOME=.work/cargo-home cargo test --release -p eterea-app --lib a_dispatch_panic_becomes_a_typed_error_and_stops_the_actor  PASS
CARGO_HOME=.work/cargo-home cargo test --release -p eterea-media --lib worker_panic_is_reported_and_the_pending_id_is_cleaned_up  PASS
python3 scripts/validate-github-workflows.py       PASS
python3 scripts/test_validate_github_workflows.py  PASS (26 checks)
python3 scripts/check-doc-links.py README.md 'docs/**/*.md'  PASS (0 broken local targets)
```

Headless UI matrix (Mesa lavapipe): the full 136-case run matched **136/136**
image and tree goldens with copy-lint 0 errors and **0 clipping warnings** under
`--strict`.

Limits: see "Remaining limits" above.
