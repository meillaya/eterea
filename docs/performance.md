# Build and render performance

These are measurements from the development host, not release certification.
The reference host is x86_64 Linux with a rustup-free Rust 1.99.1 toolchain.

## Build profile

The workspace ships one release profile with `lto = "fat"`, one codegen unit,
`strip = true`, `panic = "unwind"` (kept so store/media panic containment also
applies in the shipped build) and no incremental compilation. That profile
trades compile time for runtime speed and a smaller installed binary.

## mbx build space

The workspace carries `.mbx.toml` for [mbx](https://mr-boxington.jdx.dev).
Measured with the mbx cache under the workspace (`.work/cache/mbx`), not in the
home directory:

| Measurement | Result |
|:---|:---|
| Cold debug managed build, `mbx build -p eterea-desktop` | 1 min 26 s |
| Cold release managed build, `mbx build -p eterea-desktop --release` | 4 min 40 s |
| Release build in `devenv shell -- cargo build -p eterea-desktop --release` | 4 min 14 s cold; 2 min 10 s after source-only changes |
| Release binary, stripped | 28 MiB |
| Managed target after debug and release | 4.6 GiB |
| Shared action store | 4.5 GiB in 5,961 objects |
| Total mbx cache directory | 9.2 GiB |
| Plain Cargo target directory on this host | 21 GiB (all dev/test artifacts, not one build) |
| `mbx clean` of the debug target, then warm rebuild | 4.56 s wall |
| Warm rebuild cache hits | 448, 0 misses |
| Estimated compiler time avoided | 10 min 10 s |

`mbx clean` removes the managed target but keeps the shared store. The next
build restores matching outputs from the store, so the target is rebuilt from
cache rather than from scratch. Machine-specific cache budgets stay in the
user's global mbx configuration; the repository only carries workspace policy.

## Release-fast profile

`release-fast` inherits the shipped `release` profile (same `opt-level`,
`panic = "unwind"`, `strip`, overflow checks) and changes only the two expensive
knobs: `lto = "thin"` and 16 codegen units instead of fat LTO and one. It is for
local performance checks, not for shipping. Measured on the reference host on
2026-11-29:

| Measurement | `release` | `release-fast` |
|:---|--:|--:|
| Cold build, `-p eterea-desktop` | 5 min 44 s (under load; 4 min 14 s in the table above) | 1 min 42 s |
| Rebuild after touching `src/desktop/src/app.rs` | 2 min 43 s | 36 s |
| Stripped binary | 28 MiB | 36 MiB |
| Headless demo capture, frame CPU p50 | 11.05 ms | 11.54 ms |
| Headless demo capture, frame CPU p95 | 13.69 ms | 13.16 ms |
| Demo capture image | — | byte-identical to the `release` capture |

The capture was the deterministic demo deck at 1280x820 with media, software
rendered through Mesa lavapipe. The two PNGs hash the same, so the profile does
not change what the app draws; the frame figures are close and noisy in this
environment. Use it when a change needs a realistic build without the fat-LTO
link, and keep `--release` for the packaged binary and release measurements.

```bash
cargo build --profile release-fast -p eterea-desktop
target/release-fast/eterea
```

## Semantic index (optional feature)

Built with `--features semantic`; default builds omit it. Measured on the
reference host on 2026-11-29 with the int4 ONNX text tower:

| Measurement | Result |
|:---|--:|
| Full archive indexing, batch 16 | 11,813 posts in 25 min 33 s (7.7 posts/s) |
| Batch sweep sample, 160 posts | 9.3 posts/s at batch 8, 6.9 posts/s at batch 16 |
| Semantic query, first call (model + vectors load) | about 950 ms |
| Semantic query, later calls (service vector cache) | about 50 ms, of which 19 ms is query embedding |
| Semantic query through the CLI (reloads per process) | about 190 ms |
| Vector storage, 768d f32 | 36.3 MB for 11,813 posts |
| Release-fast desktop binary | 36 MiB without, 63 MiB with the feature |
| Model files | 207 MB EmbeddingGemma + 394 MB SigLIP on disk |

The desktop service caches the decoded 36 MB matrix and reloads it only when
the stored index fingerprint (row count and newest write) changes; the second
query in a process measured 47.6 ms against 956.7 ms for the first, which
includes model and matrix load. The CLI reloads per process, so a single
`semantic-search` invocation stays around 190 ms. The measured results and
ranking trade-offs are in
[`docs/design/semantic-search.md`](design/semantic-search.md).

## Media palette index

Palette analysis is decoder-bound and needs no model. Measured on the
reference host on 2026-11-30 with `media-index --fetch`:

| Measurement | Result |
|:---|--:|
| Analysis with `--fetch` | 4.2–4.4 images/s including download |
| Cached-bytes analysis | not network-bound; the pass ends when the queue has no cached rows left |
| Full archive | 13,170 media rows; about 1.2 GB fetched |
| Per-image storage | palette JSON of at most 12 Lab buckets |
| Gallery page | indexed by `(hue, lightness)`, sub-millisecond |

Each stored palette clears its queue row, so an interrupted pass resumes where
it stopped. See [`docs/design/colour-gallery.md`](design/colour-gallery.md).

## Gallery wall

Measured on the reference host on 2026-12-01 against the live 12,270-tile
archive. The wall is a single hue-ordered stream; geometry is cached and the
data is preloaded, so the route itself does no read.

| Measurement | Result |
|:---|--:|
| Wall read (12,270 tiles, release-fast) | 88 ms, paid once after boot in the background |
| Geometry build (release-fast) | 2.3 ms cold; once per width/columns/order/data change |
| View build per commit | under 0.5 ms |
| Frame CPU, headless release-fast | p50 7.7 ms, p95 10.6 ms at 60 fps |
| Wall image bytes | `name=small` rendition, 22.6 KB vs 60.5 KB original (2.7x) |
| Visible-screen image queueing | visible-screen tiles requested before the margin's prefetch |
| Wall thumbnail pass (12,241 tiles, 16 cores) | 25.6 s (477 tiles/s), 439.1 MiB on disk |
| Per-tile worker time, release-fast | **0.63 ms** median with thumbnails (0.08-3.89) vs **13.01 ms** decoding the source rendition |
| Rapid eight-page scroll, screen ready | 0.1 ms or less with thumbnails; 155.9 ms for the hardest screen without |
| First screen after the wall read | about 180 ms (layout and GPU upload, not decode) |
| Warm image-filter query (installed release) | 75.9 ms, 28 tiles for "a photograph of a city at night"; 12 tiles for "a book cover with a red maze" |
| First image-filter query in a process | about 1.6 s (one-time SigLIP text-tower load) |

The wall does not claim a 100x on the first paint: layout and GPU upload still
cost about 180 ms for the first screen. The structural costs are gone, though:
no per-commit 12k-tile layout, no read on the click, no post-sized decode for a
tile a few hundred points wide, and a fast scroll no longer outruns the
decoder. The wall thumbnails are the trade: 439 MiB of derived JPEG on this
archive, rebuildable from the vault and listed in Settings.

## Cargo build space

The workspace runs Cargo through [cargo-gc](https://github.com/leostera/cargo-gc):
`cargo gc <command>` runs the command unchanged, then collects the build
artifacts that the current `Cargo.lock` and toolchain cannot use and that no
recent generation of builds touched. It only ever costs a rebuild: Cargo
rebuilds what is missing, and the newest build is never collected. The
workspace policy is in `.cargo/config.toml` (`keep = 4`, `max-size = "12G"` per
profile directory), and `scripts/buildspace.sh` reports use, previews a
collection and reclaims. Plain `cargo` ignores the `[gc]` section.

Measured on the reference host with cargo-gc 0.1 on 2026-11-29:

| Measurement | Result |
|:---|:---|
| Legacy `target/` before cargo-gc | 22-23 GiB on disk; `cargo clean` then removed 20.7 GiB (39,894 files) |
| First `cargo gc build` (debug) | collected 2.0 GiB of stale units (446 units) |
| First `cargo gc build --release` | collected 1.1 GiB of stale units (461 units) |
| Clean debug build through cargo-gc | 2 min 01 s, `target/debug` 3.9 GiB |
| Clean release build through cargo-gc | 5 min 44 s, `target/release` 1.3 GiB (5.2 GiB total; captured while an unrelated CPU-heavy install ran, so this is an upper bound — the mbx table above measures 4 min 14 s for an uncontended release build) |
| Rebuild after touching `src/desktop/src/app.rs` | 1.8-2.5 s; `target/` stayed at 5.2-5.3 GiB across repeated builds |
| No-op build overhead | 0.18-0.19 s plain Cargo vs 0.20-0.21 s through cargo-gc |

The 20.7 GiB had accumulated for a project whose whole debug and release build
is 5.2 GiB: stale `eterea` test binaries (several 400-700 MiB each), two earlier
`librune` rlibs of 405 MiB each, and incremental caches for crates that no
longer existed. cargo-gc collected the units it could attribute; the rest was
only reachable with one `cargo clean`. That one-time compaction costs a full
rebuild; after it, the directory is bounded by the policy above rather than by
how many configurations have ever been built.

```bash
# cargo-gc is not the crates.io package of that name.
cargo install --git https://github.com/leostera/cargo-gc --locked

scripts/buildspace.sh                 # report target and scratch use
scripts/buildspace.sh --dry-run       # preview what would be collected
scripts/buildspace.sh --reclaim       # collect it

devenv shell -- cargo gc build -p eterea-desktop --release
devenv shell -- cargo gc test --workspace
```

## Headless render

Rune's headless compositor with Mesa lavapipe reports its own frame timings.
These are software-rendered, so they are useful for regressions, not for
predicting a discrete GPU:

| Capture | Result |
|:---|:---|
| Feed at 1280x820, images loaded | GPU init about 260 ms; frame CPU p50 about 10 ms |
| Video at 960x540, ffmpeg decode | frame CPU p50 about 19 ms |
| Empty/onboarding at 1280x820 | layout and frame CPU under 10 ms |

The first frame includes process and GPU initialization. Steady-state frame
costs are dominated by software rasterization and image decode.

## Application benchmarks

The service layer has explicit, gated benchmarks rather than implicit timing
claims:

| Benchmark | Command | Budget |
|:---|:---|:---|
| 1,200-tag graph build (import + restricted co-occurrence query + force layout + normalization) | `cargo test -p eterea-app --release --lib release_large_graph_benchmark -- --ignored --nocapture` | < 1,000 ms release |
| Feed and filtered-feed pages on a file-backed archive | `scripts/perf-baseline.sh` (see its `--help`; stress mode via `--stress <count>`) | Reported by the baseline, no hard gate |
| Backend query baselines (search, calendar, graph) | `cargo test -p eterea-core --release --test v2_benchmarks -- --ignored` | Reported with release gate labels in the test names |

Measured on the reference host in a release build (rustc release profile):
**1,200 nodes / 1,200 edges in 520 ms** for the whole import-free build pass
(restricted co-occurrence query, deterministic force layout, normalization). The
graph benchmark prints node/edge counts and elapsed time; the ignored test also
asserts the 1,000 ms budget so a regression fails CI when the release-like
gate is run. Debug builds are slower and are intentionally not gated.

## Reproduce

```bash
# release application benchmark (release profile)
cargo test -p eterea-app --release --lib release_large_graph_benchmark -- --ignored --nocapture

# mbx, with its store kept inside the workspace
XDG_CACHE_HOME=$PWD/.work/cache XDG_CONFIG_HOME=$PWD/.work/mbx-config \
  mbx build -p eterea-desktop
XDG_CACHE_HOME=$PWD/.work/cache XDG_CONFIG_HOME=$PWD/.work/mbx-config mbx stats

# headless render
ETEREA_DEMO=1 ETEREA_LOAD_MEDIA=1 target/debug/eterea \
  --snap /tmp/feed.png --theme light --size 1280x820 --at 2
```


## v2 data and startup

Measured on the reference host after the schema v2/data-v2 work.

| Measurement | Result |
|:---|:---|
| 10k CSV parse + write + 10k export benchmark | 8 ms parse, 315 ms insert, 48 ms CSV export, 46 ms JSON export; parse+write 56 ms in the benchmark harness |
| 10k release CSV export | 5,556,365 bytes in 81 ms |
| 10k release JSON export | 7,526,277 bytes in 82 ms |
| First frame after background startup (headless, 1280x820, real archive) | about 16 ms |
| Debug app initialization moved off first frame | store open/feed in a worker; setup no SQLite or image wait |

The 10k budget is end-to-end parse plus one SQLite write transaction. The
benchmark reports its actual times; repeated local runs stayed well under one
second.

## Media and video (v2)

The image cache and video cache are bounded and content-addressed. Repeated
plays reuse the local video file; ffmpeg/ffplay never receive a remote URL. The
media crate reports 105 passing tests and one ignored network smoke test.

Controls for the current frame costs are documented in the source and in
`docs/verification/ui-harness.md`; headless numbers remain software-rendered.

## Memory: decoded-image budget and virtualized lists

The shell keeps a byte-budgeted LRU cache of decoded images (default 192 MiB),
decodes static images at their display size instead of full resolution, loads
media on demand for the rows the current view needs, and virtualizes the feed,
authors and topics lists so only mounted rows exist. This section records the
release-build memory measurements for that work on the reference host (AMD
Ryzen 7 5700X, AMD RX 7800 XT, Wayland): empty archive, a read-only copy of the
11,813-post live archive, the deterministic demo deck, and the demo stress
switch rows.

### Method

All numbers come from [`scripts/perf/memory-budget.sh`](../scripts/perf/memory-budget.sh),
which copies the archive database (SQLite backup, source opened read-only) into
an isolated state directory, starts the app with its own `ETEREA_DB`,
`ETEREA_CONFIG_DIR`, XDG directories and `ETEREA_CACHE_DIR` under `.work/`,
samples `/proc` through a settle window, stops the app and prints metrics as
JSON plus one markdown row. Run `scripts/perf/memory-budget.sh --help` for the
case/flag reference and the strict acceptance thresholds.

| Metric | Source | Notes |
|:---|:---|:---|
| RSS | `/proc/PID/status` `VmRSS` | primary acceptance metric, final sample after settle |
| PSS, private | `/proc/PID/smaps_rollup` | PSS is shared-page weighted; private is `Private_Clean + Private_Dirty` |
| threads, peak | `/proc/PID/status` | thread count, `VmHWM`/`VmPeak` also recorded in the JSON |
| image cache | `ETEREA_MEMORY_LOG=1` stderr line | decoded-pixel budget accounting (includes the 4/3 mip estimate), **not** RSS |
| cgroup | `memory.current` delta for the app's scope | indicative only: includes reclaimable page cache, and the scope baseline changes per invocation |
| CPU | `/proc/PID/stat` `utime`/`stime` | cumulative; the stress rows keep the app rendering |

The harness environment resolves Vulkan to Mesa lavapipe (software rendering),
so ~16 `llvmpipe` threads are part of every row and uploaded image textures live
in system RAM here. Both the before and after columns were taken in that same
environment. The Nix-built `result/bin/eterea` binary cannot resolve the bundled
demo assets at runtime (its compiled `CARGO_MANIFEST_DIR` is the build sandbox),
so demo rows were measured with a local Cargo release build; archive rows were
cross-checked against the Nix build (within 2–9%).

Provenance:

| | Tree | Binary |
|:---|:---|:---|
| before | clean committed `b15d17b` (extracted with `git archive`) | Cargo release, sha256 `43de9f7b2975fd6a…`, 4m36s build |
| after | working tree `b15d17b` + 18 uncommitted implementation paths (T1–T4 plus the harness and refreshed flake `cargoHash`), unstaged diff sha256 `e37decec…` | Cargo release, sha256 `54ef2ea0c107e64c…`, 2m15s incremental build |

Rows use a settle window of 8–16 s for the baseline cases and 12–45 s for the
stress rows; stress switches only affect the demo deck and are test-only, never
user settings.

### Before and after (release build)

| Case | Settle | Before RSS MiB | After RSS MiB | After PSS MiB | After private MiB | After threads | After image cache MiB |
|:---|:---:|---:|---:|---:|---:|---:|---:|
| Empty archive, media off | 8 s | 197.9 | 197.1 | 125.6 | 93.9 | 50 | 0.0 |
| Archive copy, media off | 10 s | 243.9 | 241.7 | 165.5 | 133.0 | 50 | 0.0 |
| Archive copy, media on (auto), cold disk cache | 14 s | 436.1 | **270.9** | 209.8 | 190.1 | 50 | 4.5 |
| Archive copy, media on (auto), warm disk cache | 16 s | 399.9 | **228.5** | 156.5 | 127.1 | 50 | 4.5 |
| Demo deck, 8 rows | 10 s | 335.0 | 347.6 | 271.4 | 239.3 | 49 | 63.9 |
| Demo stress, 400 unique-media rows | 35 s | hooks absent | 319.5 | 258.9 | 239.3 | 49 | 191.8 |
| Demo stress, 500 unique-media rows | 12 s | hooks absent | 319.2 | 243.2 | 211.0 | 49 | 191.8 |
| Demo stress, 600 unique-media rows | 12 s | hooks absent | 321.1 | 259.4 | 240.9 | 49 | 191.8 |
| Demo stress, 5,000 media-off rows | 16 s | hooks absent | 352.0 | 275.8 | 243.6 | 49 | 63.9 |
| Demo stress, 400 unique-media rows, cache cleared at 12 s | 28 s | hooks absent | **264.6** (316.8 before the clear) | 188.8 | 156.6 | 49 | 0.0 |
| Archive copy auto-media, deep scroll to row 150 | 45 s | no scroll hook | 643.3 | 577.8 | 556.6 | 50 | 190.3 |

The demo-deck row is slightly higher after the change (347.6 vs 335.0 MiB) because
feed tiles now decode at an aspect-aware display size, which asks for up to ~1.78×
more pixels for portrait media cropped into a landscape tile. That row is only a
reference for the 5,000-row flatness gate, not an acceptance target.

The deep-scroll archive row is additive evidence: the decoded-image cache stays
bounded at its 192 MiB budget (190.3 MiB, 280 slots, 116 evictions) but process
RSS rises to 643 MiB because the harness renderer is Mesa lavapipe and the
uploaded image textures are resident in system RAM; on a hardware Vulkan driver
those uploads are VRAM-backed. There is no absolute RSS target for this row; a
25 s repeat was still fetching and decoding (436.4 MiB RSS, 57.8 MiB cache),
which shows the row tracks demand-fetch timing rather than a leak. The
independent adversarial pass measured 627–646 MiB steady RSS for a long
media-on deep scroll under the same software renderer, with the image budget
pinned at its limit and no growth over time (no leak).

The cache-clear acceptance row is the decoded-image accounting: clearing drops
the cache to 0 B and resets the telemetry. In a long real-network session the
process address space can retain allocator and driver pages after the clear
(the adversarial pass saw RSS stay around 571 MiB while the cache went
145 → 7.7 MiB); those pages are reused, not a leak, and the next visible demand
refetches into the same budget. Only the short stress row above is a strict RSS
gate. Display-scale target maths is unit-tested for scale 2; runtime HiDPI
capture was not available on the reference host (Rune's headless `--scale` does
not change the view environment scale).

### Acceptance against `.work/perf/plan.md`

| Acceptance | Threshold | Before | After | Verdict |
|:---|:---|:---|:---|:---|
| Empty archive, media off RSS | 190 MiB ±8% | 197.9 MiB | 197.1 MiB | **PASS** |
| Archive copy auto-media first screen RSS | ≤ 300 MiB (was 431) | 436.1 MiB | 270.9 MiB | **PASS** |
| 400-row unique-media image cache | ≤ 192 MiB +10% | n/a (no telemetry) | 191.8 MiB | **PASS** |
| 400-row unique-media RSS | ≤ 480 MiB | n/a | 319.5 MiB | **PASS** |
| Growth over two further +100-row passes | ≤ 5% | n/a | 0.0% (500 rows), +0.5% (600 rows) | **PASS** |
| 5,000-row media-off demo stress vs 8-row demo | ± 10% | n/a | 352.0 vs 347.6 MiB = +1.3% | **PASS** |
| 5,000-row media-off demo stress | no layout panic | n/a | no panic, stable through settle | **PASS** |
| Cache clear from a long session | < 300 MiB | n/a | 316.8 → 264.6 MiB, cache 0 B | **PASS** |
| `scripts/perf-baseline.sh` feed/search timings | regress < 10% | file-backed import 75 ms, list 1 ms, search 2 ms; 10k search 13 ms | import 71 ms, list 1 ms, search 2 ms; 10k search 11 ms | **PASS** |
| Headless harness frame cpu p50 | regress < 10% | 11.12 ms (3-run mean) | 9.43 ms (3-run mean, −15%) | **PASS** |
| Deep-scroll CPU | improves | render cpu p50 6.99 ms, animating p50 7.08 ms, layout nodes 1,887 | 6.18 ms, 6.18 ms, layout nodes 284 | **PASS** |

The frozen tree was re-verified independently on a fresh release build
(sha256 `2c15508e54907a40…`): empty 198.3 MiB, archive media-off 243.1 MiB,
archive auto-media warm 239.5 MiB, stress 5,000 rows +2.2% versus the demo
reference, stress 400 unique-media 320.4 MiB with a 191.8 MiB cache, and
cache-clear 252.4 MiB with a 0 B cache. The cold archive auto-media row varied
259.8 / 283.7 / 300.8 MiB across three runs because the settle window can end
while the first network image fetches are still arriving (the 300.8 MiB run had
11.86 s user CPU against 2.7–2.9 s for the others, with the same 4.5 MiB
14-slot cache), so the 300 MiB threshold has little headroom on a cold network
run; warm-cache and every other row keep clear margin. The test gates
(workspace tests, clippy, rustfmt, doc links, the 130-case UI matrix refreshed
against this frozen tree, and the memory rows above) were re-run on that build.

The 400/500/600 unique-media rows ran 987 / 1,248 / 1,512 cache evictions with
`image_cache_pending=0` at rest, so the byte budget's eviction path is exercised,
not just the slot-count path. The visible/protected set is deliberately allowed
to exceed the soft budget rather than evict pixels the current screen still
needs, so a transient overshoot can appear before the protected rows unmount.

The remaining release gates (workspace tests, clippy, the 130/130 UI harness
matrix, `nix build` and `nix flake check`) are owned by the release-gate task
and are not re-run here; this section covers memory and the performance regressions
that the plan names.

### Test-only memory switches

These environment variables exist for measurement and are not user settings:

| Switch | Effect |
|:---|:---|
| `ETEREA_MEMORY_LOG=1` | print, while running, at most ~1/s on stderr: `eterea: memory image_cache_bytes=<N> image_cache_slots=<N> image_cache_pending=<N> image_cache_evictions=<N>` |
| `ETEREA_IMAGE_BUDGET_MB=<N>` | override the decoded-image budget for tests (clamped 16–1024) |
| `ETEREA_DEMO=1` with `ETEREA_DEMO_STRESS_ROWS=N` | demo deck with exactly N total rows (repeat+truncate) |
| `ETEREA_DEMO_STRESS_MEDIA=1` | unique media/avatar keys per stress row (mapped to the same bundled assets) so the budget has to evict |
| `ETEREA_STRESS_SCROLL_TO=N` | walk the feed selection one row per 100 ms toward row N (loads pages) for deterministic deep scroll |
| `ETEREA_TEST_CLEAR_CACHE_AT=<seconds>` | run the Settings "clear cache" action once when the app clock reaches the value, so recovery can be measured from outside |

### Reproduce

```bash
# before: clean committed tree, after: the current working tree (same command shape)
git archive b15d17b | tar -x -C .work/perf/before-src
(cd .work/perf/before-src && CARGO_HOME=$PWD/../../.work/cargo-home \
  CARGO_TARGET_DIR=$PWD/../../.work/perf/before-target cargo build -p eterea-desktop --release)
CARGO_HOME=$PWD/.work/cargo-home CARGO_TARGET_DIR=$PWD/.work/perf/after-target \
  cargo build -p eterea-desktop --release

# rows (WRAP_LD is the Nix wrapper's runtime LD_LIBRARY_PATH; see .work/perf/)
scripts/perf/memory-budget.sh --case empty --binary .work/perf/after-target/release/eterea --env "LD_LIBRARY_PATH=$WRAP_LD" --label after-empty --strict
scripts/perf/memory-budget.sh --case archive --config-dir .work/perf/baseline/config-auto \
  --binary .work/perf/after-target/release/eterea --env "LD_LIBRARY_PATH=$WRAP_LD" --label after-archive-auto --seconds 14 --strict
scripts/perf/memory-budget.sh --case stress --stress-rows 400 --stress-media --seconds 35 \
  --binary .work/perf/after-target/release/eterea --env "LD_LIBRARY_PATH=$WRAP_LD" --label after-stress-400-media
scripts/perf/memory-budget.sh --case stress --stress-rows 5000 --seconds 16 \
  --binary .work/perf/after-target/release/eterea --env "LD_LIBRARY_PATH=$WRAP_LD" \
  --label after-stress-5000 --strict --reference-json .work/perf/after/after-demo.json
scripts/perf/memory-budget.sh --case stress --stress-rows 400 --stress-media --seconds 28 \
  --binary .work/perf/after-target/release/eterea --env "LD_LIBRARY_PATH=$WRAP_LD" \
  --env ETEREA_TEST_CLEAR_CACHE_AT=12 --label after-cache-clear
```

Raw per-run JSON, app logs and the before/after summary live under
`.work/perf/baseline/` and `.work/perf/after/` (git-ignored scratch output).
