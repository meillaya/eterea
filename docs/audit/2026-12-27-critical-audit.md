# Critical audit and remediation

Date: 2026-12-27. Scope: the whole current tree (`src`, `scripts`, docs,
workflows, release wiring). Status: **high-severity findings remediated in the
working tree; remaining findings listed below.**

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
the current code before being carried forward. Six scoped remediation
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
| Docs | UI-matrix and schema-version evidence was stale | P2/P3 | Counts/evidence corrected; architecture records schema v10 and v9/v10 migrations; CHANGELOG updated |

## Still open

| Area | Finding | Severity |
| --- | --- | --- |
| Backend | Malformed import rows/zip entries are still dropped silently with no rejected-row report | P2 |
| Backend | Lower seed residuals: `bulk_set_read` counts matched rather than changed rows; Unicode tag folding differs between Rust and SQLite `NOCASE`; `MediaType::from_url` classifies by substring; directory `LIKE` filters treat `%`/`_` as wildcards; open-time PRAGMA/full-scan behavior | P2/P3 |
| App/store | Unbounded, non-coalesced command queue; every search keystroke can queue a full query (semantic: an embedding) | P2 |
| App/store | Shutdown is fire-and-forget and never joined; queued/in-flight writes can be lost at exit | P2 |
| App/store | Dispatch has no panic containment; a panic kills the sole store actor without a typed stopped state | P2 |
| Media | Durable image/video stores accept HTTP-gated but unvalidated bodies and never evict on later decode failure | P2 |
| Media | Offline preload stores quoted video/GIF posters as `Poster` while the shell requests them as `Image`, leaving those quotes blank offline | P2 |
| Desktop | Lightbox is fixed 1100×700 at the 960×640 minimum; previous/next hit zones overlap at the left edge | P2 |
| Desktop | Remaining lower-severity seed items: reduced-motion coverage, text scaling/chrome, key-sheet drift and `g g`/`G`, calendar week click, muted-on-band contrast, swallowed graph errors, favourite race | P2/P3 |
| UI harness | Full 136-case run matches all image/tree goldens, but `scene/keys/960x640` has two clipping warnings because the 713 pt key sheet exceeds the 640 pt window; `--strict` fails those two cases | P2 |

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
   rejected count and show it in preview/summary.
7. **Let notes be browsed** — add a `has_note` composable filter, chip/palette
   entry and bounded note excerpt.

## Verification

Reference host, 2026-12-27:

```text
cargo fmt --all -- --check                         PASS
cargo test --workspace                             PASS (default features)
cargo clippy --workspace --all-targets -- -D warnings  PASS
python3 scripts/validate-github-workflows.py       PASS
python3 scripts/test_validate_github_workflows.py  PASS (26 checks)
python3 scripts/check-doc-links.py README.md 'docs/**/*.md'  PASS (0 broken local targets)
```

Headless UI matrix (Mesa lavapipe): the full 136-case run matched **136/136**
image and tree goldens with copy-lint 0 errors, and reported the two
`scene/keys/960x640` clipping warnings above; the focused 38-case regression
subset passed under `--strict`.

Limits: the semantic-feature build could not be compiled in this environment
because its optional Cargo dependencies are not cached and the registry cache
is read-only; the extracted fusion helper is compiled and tested in the default
build. The key-sheet clipping, remaining findings above, and the research
recommendations were not silently folded into this pass.
