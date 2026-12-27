#!/usr/bin/env bash
# Install the pinned fuzz toolchain into <repo>/.tools.
#
# Guarantees:
#   * every write stays inside the eterea workspace (default $repo/.tools);
#   * no sudo, no system package manager, no global rustup/cargo state;
#   * failures are recorded per step and do not stop the remaining steps.
#
# Usage:
#   scripts/fuzz/install.sh                  # install nightly and cargo-fuzz
#   scripts/fuzz/install.sh --force          # redownload / reinstall everything
#   DOWNLOAD_TIMEOUT=120 scripts/fuzz/install.sh   # shorter network budget
#
# Layout after a successful run:
#   .tools/rustup/            RUSTUP_HOME for the pinned nightly toolchain
#   .tools/cargo-home-rustup  CARGO_HOME used only by rustup; its bin/ holds
#                             the rustup shim
#   .tools/cargo-fuzz/        cargo-fuzz install root (bin/cargo-fuzz)
#   .tools/downloads/         cached rustup-init (sha256-verified)
#   .tools/logs/              per-step logs and install-status.txt
#
# Use scripts/fuzz/fuzz.sh to run the targets. If the network is unavailable,
# this stops after DOWNLOAD_TIMEOUT/BUILD_TIMEOUT seconds per artifact and
# records exactly which command failed; the scripts remain runnable on a
# machine that can download later.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
# shellcheck source=versions.env
source "${SCRIPT_DIR}/versions.env"

TOOLS="${ROOT}/.tools"
DOWNLOADS="${TOOLS}/downloads"
LOGS="${TOOLS}/logs"
TMP="${TOOLS}/tmp"
STATUS_FILE="${LOGS}/install-status.txt"
RUSTUP_HOME="${TOOLS}/rustup"
RUSTUP_CARGO_HOME="${TOOLS}/cargo-home-rustup"
RUSTUP_BIN="${RUSTUP_CARGO_HOME}/bin/rustup"

FORCE=0
for arg in "$@"; do
    case "${arg}" in
        --force) FORCE=1 ;;
        -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
        *) echo "unknown argument: ${arg}" >&2; exit 2 ;;
    esac
done

mkdir -p "${TOOLS}" "${DOWNLOADS}" "${LOGS}" "${TMP}" "${RUSTUP_HOME}" "${RUSTUP_CARGO_HOME}"
: > "${STATUS_FILE}.new"

say()  { printf '%s\n' "$*"; }
note() { printf '  %s\n' "$*"; }
record() { # record <tool> <status> <detail>
    printf '%-6s %-9s %s\n' "$1" "$2" "$3" >> "${STATUS_FILE}.new"
}
have() { command -v "$1" >/dev/null 2>&1; }

if [ ! -f "${ROOT}/fuzz/Cargo.toml" ]; then
    say "fuzz targets missing at ${ROOT}/fuzz" >&2
    exit 2
fi
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
    say "unsupported host: $(uname -s)/$(uname -m); the pins in versions.env are x86_64 Linux only" >&2
    exit 2
fi
if ! have curl || ! have sha256sum; then
    say "install.sh needs curl and sha256sum on PATH" >&2
    exit 2
fi

# download <url> <dest> <sha256> <logfile>
# Skips a file whose sha256 already matches. A partial file is never reused:
# transfer goes to <dest>.part and is removed on failure.
download() {
    local url="$1" dest="$2" sha="$3" logfile="$4"
    if [ -f "${dest}" ] && [ "${FORCE}" -eq 0 ]; then
        if echo "${sha}  ${dest}" | sha256sum -c - >/dev/null 2>&1; then
            note "cached $(basename "${dest}")"
            return 0
        fi
        note "checksum mismatch, refetching $(basename "${dest}")"
        rm -f "${dest}"
    fi
    rm -f "${dest}.part"
    note "GET ${url} (timeout ${DOWNLOAD_TIMEOUT}s)"
    curl --location --fail --show-error \
        --connect-timeout "${CONNECT_TIMEOUT}" \
        --max-time "${DOWNLOAD_TIMEOUT}" \
        --retry 2 --retry-delay 3 \
        --output "${dest}.part" "${url}" >>"${logfile}" 2>&1
    local code=$?
    if [ "${code}" -ne 0 ]; then
        rm -f "${dest}.part"
        return "${code}"
    fi
    echo "${sha}  ${dest}.part" | sha256sum -c - >>"${logfile}" 2>&1 || {
        note "sha256 mismatch for ${url}; refusing to install"
        rm -f "${dest}.part"
        return 3
    }
    mv "${dest}.part" "${dest}"
}

# rustup_env <command...>: run a command with rustup state inside the workspace.
rustup_env() {
    RUSTUP_HOME="${RUSTUP_HOME}" CARGO_HOME="${RUSTUP_CARGO_HOME}" \
        PATH="${RUSTUP_CARGO_HOME}/bin:${PATH}" "$@"
}

# ensure_rustup <logfile>: install rustup 1.29.3 under .tools if missing.
ensure_rustup() {
    local logfile="$1"
    if [ -x "${RUSTUP_BIN}" ] && [ "${FORCE}" -eq 0 ]; then
        return 0
    fi
    local bin="${TOOLS}/rustup-init"
    download "${RUSTUP_INIT_URL}" "${bin}" "${RUSTUP_INIT_SHA256}" "${logfile}" || return 1
    chmod +x "${bin}"
    RUSTUP_HOME="${RUSTUP_HOME}" CARGO_HOME="${RUSTUP_CARGO_HOME}" \
        timeout "${BUILD_TIMEOUT:-300}" "${bin}" -y --no-modify-path --profile minimal \
        --default-toolchain none >>"${logfile}" 2>&1
    if [ ! -x "${RUSTUP_BIN}" ]; then
        # Older rustup puts the binary in RUSTUP_HOME/bin instead of CARGO_HOME/bin.
        if [ -x "${RUSTUP_HOME}/bin/rustup" ]; then
            RUSTUP_BIN="${RUSTUP_HOME}/bin/rustup"
        else
            note "rustup binary missing after rustup-init"
            return 1
        fi
    fi
}

install_nightly() {
    local log="${LOGS}/install-nightly.log"
    : > "${log}"
    say "[nightly] ${FUZZ_NIGHTLY} (${FUZZ_RUSTC_VERSION})"
    if ! ensure_rustup "${log}"; then
        record nightly FAIL "ensure_rustup"
        return 1
    fi
    local toolchain_dir="${RUSTUP_HOME}/toolchains/${FUZZ_NIGHTLY}-x86_64-unknown-linux-gnu"
    if [ "${FORCE}" -eq 0 ] && [ -x "${toolchain_dir}/bin/cargo" ]; then
        note "already installed"
    else
        rustup_env timeout "${BUILD_TIMEOUT:-300}" "${RUSTUP_BIN}" toolchain install \
            "${FUZZ_NIGHTLY}" --profile minimal >>"${log}" 2>&1 \
            || { record nightly FAIL "rustup toolchain install ${FUZZ_NIGHTLY}"; return 1; }
    fi
    if [ ! -x "${toolchain_dir}/bin/cargo" ]; then
        record nightly FAIL "cargo missing after rustup toolchain install"
        return 1
    fi
    local version
    version="$("${toolchain_dir}/bin/cargo" --version 2>&1 | head -1)"
    note "installed: ${version}"
    record nightly OK "${version} (${FUZZ_NIGHTLY})"
}

install_fuzz() {
    local log="${LOGS}/install-fuzz.log"
    : > "${log}"
    say "[fuzz] cargo-fuzz ${CARGO_FUZZ_VERSION}"
    if [ "${FORCE}" -eq 0 ] && [ -x "${TOOLS}/cargo-fuzz/bin/cargo-fuzz" ]; then
        note "already installed: $("${TOOLS}/cargo-fuzz/bin/cargo-fuzz" --version 2>&1 | head -1)"
        record fuzz already "${TOOLS}/cargo-fuzz"
        return 0
    fi
    if ! have cargo; then
        record fuzz FAIL "cargo not on PATH"
        return 1
    fi
    mkdir -p "${TOOLS}/cargo-home" "${TOOLS}/target"
    CARGO_HOME="${TOOLS}/cargo-home" \
    CARGO_TARGET_DIR="${TOOLS}/target/cargo-fuzz" \
        timeout "${BUILD_TIMEOUT:-300}" cargo install cargo-fuzz \
        --version "${CARGO_FUZZ_VERSION}" --locked --root "${TOOLS}/cargo-fuzz" \
        >>"${log}" 2>&1 || { record fuzz FAIL "cargo install cargo-fuzz --version ${CARGO_FUZZ_VERSION}"; return 1; }
    local version
    version="$("${TOOLS}/cargo-fuzz/bin/cargo-fuzz" --version 2>&1 | head -1)"
    note "installed: ${version}"
    record fuzz OK "${version}"
}

failures=0
install_nightly || failures=$((failures + 1))
install_fuzz || failures=$((failures + 1))

if [ -x "${RUSTUP_HOME}/toolchains/${FUZZ_NIGHTLY}-x86_64-unknown-linux-gnu/bin/cargo" ] \
    && [ -x "${TOOLS}/cargo-fuzz/bin/cargo-fuzz" ]; then
    :
else
    failures=$((failures + 1))
fi

# Reproducibility note: the tool dirs are disposable; downloads are checked
# against versions.env sha256 pins. Do not commit .tools (it is large binary
# tooling); the script keeps a .gitignore inside .tools so a stray `git add .`
# does not stage 200+ MB of binaries.
if [ ! -f "${TOOLS}/.gitignore" ]; then
    printf '*\n!.gitignore\n' > "${TOOLS}/.gitignore"
fi

mv "${STATUS_FILE}.new" "${STATUS_FILE}"
say ""
say "tool status (${STATUS_FILE}):"
cat "${STATUS_FILE}"
say ""
say "logs: ${LOGS}/install-*.log"
if [ "${failures}" -ne 0 ]; then
    say "FAILED: the fuzz toolchain did not install; see the logs above." >&2
    say "Each log ends with the exact failing command." >&2
    exit 1
fi
say "fuzz toolchain installed under ${TOOLS}"
