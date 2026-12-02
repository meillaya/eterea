#!/usr/bin/env bash
# Install the local image-search model (SigLIP 2 int8) for eterea.
#
#   bash scripts/install-semantic-model.sh            # download if missing
#   bash scripts/install-semantic-model.sh --dry-run  # show the plan only
#   bash scripts/install-semantic-model.sh --force    # re-download and verify
#
# Downloads the pinned int8 text tower, vision tower and tokenizer (about
# 394 MB) from the public ONNX export into the same cache directory the app
# and CLI read by default:
#
#   ~/.cache/eterea/models/siglip2-base-patch16-224-int8/
#
# Every file is checked against its pinned SHA-256 before it is renamed into
# place, so a truncated download or a changed mirror is refused instead of
# being served as a different model. Override the destination with
# ETEREA_SIGLIP_DIR (the app honours the same variable), and the binary with
# ETEREA_CLI (defaults to `eterea-cli` on PATH, or the one beside this repo).
#
# The model is optional: without it, keyword and text-vector search still work
# and image search quietly contributes nothing.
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
