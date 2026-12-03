#!/usr/bin/env bash
# Install eterea's local search models.
#
#   bash scripts/install-semantic-model.sh            # both models if missing
#   bash scripts/install-semantic-model.sh --text     # EmbeddingGemma only
#   bash scripts/install-semantic-model.sh --siglip   # SigLIP 2 only
#   bash scripts/install-semantic-model.sh --dry-run  # show the plan only
#   bash scripts/install-semantic-model.sh --force    # re-download and verify
#
# Downloads the pinned files from the public ONNX exports into the cache the
# app and CLI read by default:
#
#   ~/.cache/eterea/models/siglip2-base-patch16-224-int8/   (image, ~394 MB)
#   ~/.cache/eterea/models/embeddinggemma-2-onnx/           (text,  ~197 MB)
#
# Every file is checked against its pinned size and SHA-256 before it is
# renamed into place, so a truncated download or a changed mirror is refused
# instead of being served as a different model. Override the destinations with
# ETEREA_SIGLIP_DIR / ETEREA_GEMMA_DIR (the app honours the same variables),
# and the binary with ETEREA_CLI (defaults to `eterea-cli` on PATH, or the one
# beside this repo).
#
# The models are optional: without SigLIP image search is quiet, without
# EmbeddingGemma text-vector search is quiet, and keyword search always works.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

if [ -n "${ETEREA_CLI:-}" ]; then
    CLI=$ETEREA_CLI
elif command -v eterea-cli >/dev/null 2>&1; then
    CLI=$(command -v eterea-cli)
elif [ -x "$ROOT/target/release/eterea-cli" ]; then
    CLI=$ROOT/target/release/eterea-cli
elif [ -x "$ROOT/.work/rune-spike/target/debug/eterea-cli" ]; then
    CLI=$ROOT/.work/rune-spike/target/debug/eterea-cli
else
    echo "install-semantic-model: eterea-cli not found; build it or set ETEREA_CLI" >&2
    exit 2
fi

exec "$CLI" model-install "$@"
