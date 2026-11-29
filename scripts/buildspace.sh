#!/usr/bin/env bash
# Report, preview and reclaim Cargo build space with cargo-gc.
#
# The workspace keeps ./target near the size of one build by running Cargo
# through cargo-gc (see docs/development.md). This script is the convenience
# entry point: it shows what the target directory and the local scratch dirs
# cost, previews what cargo-gc would collect, and optionally collects it.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$script_dir/.." && pwd)
cd "$repo_root"

usage() {
  cat <<'USAGE'
Usage:
  scripts/buildspace.sh                 Report build-space use
  scripts/buildspace.sh --dry-run       Preview what cargo-gc would collect
  scripts/buildspace.sh --reclaim       Collect what no recent build can use
  scripts/buildspace.sh --help

cargo-gc is looked up on PATH and in .tools/bin/. Install it from
https://github.com/leostera/cargo-gc and put it where this script can find it:

  cargo install --git https://github.com/leostera/cargo-gc --locked
  # or unpack a release archive into .tools/bin/cargo-gc

--reclaim only removes build artifacts: Cargo rebuilds whatever is missing.
USAGE
}

gc_bin() {
  if command -v cargo-gc >/dev/null 2>&1; then
    command -v cargo-gc
  elif [ -x "$repo_root/.tools/bin/cargo-gc" ]; then
    printf '%s\n' "$repo_root/.tools/bin/cargo-gc"
  else
    return 1
  fi
}

human() {
  du -sh "$@" 2>/dev/null || true
}

report() {
  printf 'target\t%s\n' "$(human target | cut -f1)"
  for profile in target/debug target/release; do
    [ -d "$profile" ] && printf '%s\t%s\n' "$profile" "$(human "$profile" | cut -f1)"
  done
  if [ -d .work ]; then
    printf '.work scratch\t%s\n' "$(human .work | cut -f1)"
  fi
  printf 'filesystem\t%s\n' "$(df -h . | awk 'NR==2 {print $4 " free of " $2}')"
  if bin=$(gc_bin); then
    printf 'cargo-gc\t%s (%s)\n' "$("$bin" --version)" "$bin"
  else
    printf 'cargo-gc\tnot found; see --help\n'
  fi
}

cleanup_dir=""
cleanup() {
  if [ -n "$cleanup_dir" ]; then
    rm -rf "$cleanup_dir"
  fi
}

run_gc() {
  local mode=$1
  if ! bin=$(gc_bin); then
    printf 'cargo-gc not found; run scripts/buildspace.sh --help\n' >&2
    exit 2
  fi
  # cargo resolves a subcommand as `cargo-<name>` on PATH. Link the binary we
  # found into a private directory instead of requiring the user's PATH layout.
  cleanup_dir=$(mktemp -d "${TMPDIR:-/tmp}/eterea-buildspace.XXXXXX")
  trap cleanup EXIT
  ln -s "$bin" "$cleanup_dir/cargo-gc"
  case "$mode" in
    dry-run) PATH="$cleanup_dir:$PATH" cargo gc --unused --dry-run ;;
    reclaim) PATH="$cleanup_dir:$PATH" cargo gc --unused ;;
  esac
}

case "${1:-}" in
  "") report ;;
  --dry-run) report; printf '\nProjected reclaim:\n'; run_gc dry-run ;;
  --reclaim) report; printf '\nCollecting:\n'; run_gc reclaim; printf '\nAfter:\n'; report ;;
  --help|-h) usage ;;
  *)
    usage >&2
    exit 2
    ;;
esac
