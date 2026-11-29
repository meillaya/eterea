# Development

## Environment

Use the devenv shell. It pins Rust 1.99.1 (Rune's pinned revision needs the
stabilized language features), supplies the native libraries Rune needs, and
`ffmpeg` for video playback:

```bash
devenv shell
```

With direnv, entering the checkout activates the same shell through `.envrc`.
The host in this workspace also has a workspace-local Rust cache at
`.work/cargo-home` and a target directory at `.work/rune-spike/target`; they are
not part of the repository.

A Nix flake also runs and builds the packaged binary:

```bash
nix run .#             # launch the app without installing it
nix build .#default    # ./result/bin/eterea, eterea-cli, desktop entry and icons
```

The flake vendors the locked Cargo dependencies in a fixed-output derivation, so
the first build needs network access; it targets Linux and does not provide a
development shell (use devenv for that).

## Commands

```bash
# Run the desktop app
devenv shell -- cargo run -p eterea-desktop

# Check the workspace
devenv shell -- cargo check --workspace

# Tests
devenv shell -- cargo test --workspace

# Release build
devenv shell -- cargo build -p eterea-desktop --release

# Release-like build for local performance checks (thin LTO; much faster link)
devenv shell -- cargo build --profile release-fast -p eterea-desktop

# Verification gate (pinned tools in .tools/)
bash scripts/verify/all.sh --strict --fast
FUZZ_TIME=10 bash scripts/verify/fuzz.sh
```

Run Cargo through [cargo-gc](https://github.com/leostera/cargo-gc) when you
build repeatedly: `cargo gc build` and `cargo gc test` behave like the plain
commands, then collect the artifacts that no recent build can use, so `target/`
stays near the size of one build. The workspace policy is in
`.cargo/config.toml`, and `scripts/buildspace.sh` reports the space, previews a
collection and reclaims it. The measurements are in
[`docs/performance.md`](performance.md#cargo-build-space). cargo-gc is not the
crates.io package of that name:

```bash
cargo install --git https://github.com/leostera/cargo-gc --locked
devenv shell -- cargo gc build -p eterea-desktop
```

If `target/` predates cargo-gc, `scripts/buildspace.sh --dry-run` shows what a
collection would remove; one `cargo clean` followed by a rebuild through
cargo-gc compacts the rest at the cost of a full rebuild.

## Semantic index (experimental)

Schema v9 can store and rank precomputed embeddings, but no model runtime ships
in the app yet. The CLI path is the way to exercise it, on a copy of an archive
(`ETEREA_DB`):

```bash
cp ~/.local/share/eterea/bookmarks.db /tmp/eterea-copy.db
export ETEREA_DB=/tmp/eterea-copy.db
eterea-cli embedding-status semantic-256
eterea-cli embedding-import semantic-256 vectors.jsonl
eterea-cli hybrid-search semantic-256 query.json "search words"
```

The design, measured costs and the remaining model work are in
[`docs/design/semantic-search.md`](design/semantic-search.md).

`verification/kani` and `verification/miri` are standalone crates with their own
lockfiles and are intentionally not workspace members. Run them through the
scripts above or `scripts/verify/ci.sh`.

Formatting and clippy require rustfmt and clippy in the active toolchain. This
host's rustup-free toolchain does not include them; devenv's toolchain does.

## Live checks

Run the app on a graphical session and check:

- the window opens decorated at 1280x820 and resizes to the 960x640 minimum
- an empty data directory shows the onboarding state and a real file picker
- CSV, JSON and X archive imports preview before writing and skip duplicates
- search filters while typing; Enter opens the first result
- `j`/`k`, `Enter`, `Esc`, `/`, `:`, `?`, `f`, `c`, `o`, `m` and `Space` work
- author and tag filters return to the feed and clear with `Esc`
- the graph and calendar routes use the archive data
- light, dark and text-size choices survive a restart
- remote images stay hidden until `m`, and images open in the lightbox
- video downloads through the app and plays with the system `ffmpeg`

## Test-only switches

These environment variables exist for headless captures and tests; they are not
user settings:

| Variable | Effect |
|:---|:---|
| `ETEREA_DEMO=1` | Use the local eight-post deck and bundle assets; no database or network. |
| `ETEREA_ROUTE=feed\|authors\|topics\|graph\|calendar\|import\|settings\|detail` | Start on a route. |
| `ETEREA_SELECTED=N` | Select a feed index after the first page loads. |
| `ETEREA_PLAY=1` | Start the selected post's video after the feed arrives. |
| `ETEREA_MEMORY_LOG=1` | Print `eterea: memory image_cache_bytes=… image_cache_slots=… image_cache_pending=… image_cache_evictions=…` to stderr about once a second. |
| `ETEREA_IMAGE_BUDGET_MB=N` | Override the decoded-image budget (default 192 MiB, clamped 16–1024). |
| `ETEREA_DEMO_STRESS_ROWS=N` | With `ETEREA_DEMO=1`, repeat the demo deck N times; `ETEREA_DEMO_STRESS_MEDIA=1` also gives every row unique media/avatar keys mapped to the same bundled assets. Test-only memory-harness switches. |
| `ETEREA_STRESS_SCROLL_TO=N` | Walk the feed selection to row N one step per 100 ms, loading pages, so a windowed memory run has a deterministic deep scroll. |
| `ETEREA_TEST_CLEAR_CACHE_AT=SECONDS` | Run the Settings "clear cache" action once at that app-clock time, so the memory harness can measure recovery. |
| `ETEREA_IMPORT=PATH` | Preview a file without opening the picker. |
| `ETEREA_DB=PATH` | Open a specific SQLite database instead of the platform default. |
| `ETEREA_CONFIG_DIR=PATH` | Keep `settings.json` in a test directory. |

Headless rendering needs a Vulkan adapter. Without a GPU, Mesa lavapipe works:

```bash
export VK_ICD_FILENAMES=/nix/store/1vkzwrp4ny20iljfnv9valq0bfn8czlv-mesa-26.2.3/share/vulkan/icd.d/lvp_icd.x86_64.json
export LD_LIBRARY_PATH=/nix/store/1vkzwrp4ny20iljfnv9valq0bfn8czlv-mesa-26.2.3/lib
```

## UI captures

The Rune compositor can render without a window:

```bash
.work/rune-spike/target/debug/eterea \
  --snap docs/assets/previews/feed-light.png \
  --theme light --size 1280x820 --at 2
```

Scenes are listed with `--list-scenes`. The headless UI harness runs the full
scene and route matrix; see
[`verification/ui-harness.md`](verification/ui-harness.md).

## Build storage

The workspace carries an `.mbx.toml` policy for
[mbx](https://mr-boxington.jdx.dev). With mbx installed:

```bash
mbx build -p eterea-desktop --release
mbx stats
```

Do not commit machine-specific mbx paths or cache budgets. The repository policy
contains only workspace-wide build settings.
