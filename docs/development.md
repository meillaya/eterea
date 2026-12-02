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

A Nix flake also runs and builds the packaged binary. The default package
includes the optional semantic search feature (the CLI gains the embedding
commands and the app the palette toggle); `.#minimal` builds the same app
without ONNX Runtime:

```bash
nix run .#             # launch the app without installing it (semantic build)
nix build .#default    # semantic package: ./result/bin/eterea, eterea-cli, icons
nix build .#minimal    # same app without ONNX Runtime
```

The flake vendors the locked Cargo dependencies and the pinned ONNX Runtime
static library in fixed-output derivations, so the first build needs network
access; it targets Linux and does not provide a development shell (use devenv
for that). The model files are still not bundled, see the semantic section
below.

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

The semantic index is an optional build. The default build does not compile the
ONNX embedder, so nothing changes for readers who do not turn it on.

```bash
# build the CLI with the embedder
cargo build -p eterea-core --features semantic --bin eterea-cli

# build the desktop shell with the palette toggle
cargo build -p eterea-desktop --features semantic
```

The feature statically links ONNX Runtime: a release-fast desktop build grows
from 36 MiB to 63 MiB, and the model files add about 207 MB on disk. Builds
with the feature need network access for the ONNX Runtime binary the first time.
If cargo reports an `ort-sys` extraction failure such as `File exists` after
switching feature sets or profiles, remove the stale `target/*/build/ort-sys-*`
directories and rebuild; the build script reuses its output directory.


The model is not downloaded automatically. Put the int4 text tower and the
tokenizer under `<cache dir>/eterea/models/embeddinggemma-2-onnx/`, or point
`ETEREA_EMBED_MODEL` and `ETEREA_EMBED_TOKENIZER` at them:

```bash
base=https://huggingface.co/onnx-community/embeddinggemma-2-ONNX/resolve/main
dir="${XDG_CACHE_HOME:-$HOME/.cache}/eterea/models/embeddinggemma-2-onnx"
mkdir -p "$dir/onnx"
curl -L -o "$dir/onnx/model_q4.onnx" "$base/onnx/model_q4.onnx"
curl -L -o "$dir/onnx/model_q4.onnx_data" "$base/onnx/model_q4.onnx_data"
curl -L -o "$dir/tokenizer.json" "$base/tokenizer.json"
```

The image-search (SigLIP 2) export is a one-command install: `eterea-cli
model-install` (or `bash scripts/install-semantic-model.sh`) downloads the
three pinned files into `<cache dir>/eterea/models/siglip2-base-patch16-224-int8/`
and verifies each SHA-256 before moving it into place. Settings → `search
model` offers the same install when the export is missing.

Fill the queue (about 25 minutes for 11.8k posts on the reference host) and
search. `ETEREA_DB` points the CLI at a copy, matching the rest of the CLI:

```bash
export ETEREA_DB=/tmp/eterea-copy.db
eterea-cli embedding-index --limit 500      # fill up to 500 queued posts
eterea-cli embedding-status
eterea-cli semantic-search how to learn japanese
```

In the desktop shell built with `--features semantic` (the Nix default), the
command palette gains `semantic search`, which toggles hybrid ranking for text
queries; a filtered
feed (tag, author, date, favorites, unread, media) keeps the keyword path. The
design, measured costs and the remaining gaps are in
[`docs/design/semantic-search.md`](design/semantic-search.md).

### Colour gallery (no model needed)

The gallery sorts saved images by hue. The palette pass is free and offline by
default: it only analyses images already in the media cache. `--fetch` opts in
to downloading the rest (about 1.2 GB for the reference archive):

```bash
eterea-cli media-status                      # analysed and pending palettes
eterea-cli media-index                       # cached images only
eterea-cli media-index --fetch               # opt in to downloading
eterea-cli media-index --fetch --requeue-missing-dims
```

`--requeue-missing-dims` re-queues analysed rows whose `media.width`/`height`
are still unknown, so one more pass records the aspect ratio the masonry needs.
The pass is resumable and drops bytes it can never fetch or decode. In the
desktop shell the command palette gains `gallery`: a hue-ordered masonry of
every analysed image, one page at a time, where a click opens the post. Design
and measurements are in
[`docs/design/colour-gallery.md`](design/colour-gallery.md).
