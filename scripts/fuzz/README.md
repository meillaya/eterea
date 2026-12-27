# scripts/fuzz — pinned fuzz toolchain

The fuzz toolchain installs under **`<repo>/.tools/`** and is driven from these
scripts. Nothing is installed system-wide, `sudo` is never used, and no global
`~/.cargo` / `~/.rustup` state is read or written.

| Tool | Pin | Installed at |
| --- | --- | --- |
| nightly | `nightly-2026-11-16` | `.tools/rustup/toolchains/` |
| rustup | `1.29.3` | `.tools/cargo-home-rustup/bin/rustup` |
| cargo-fuzz | `0.13.2` | `.tools/cargo-fuzz/bin/cargo-fuzz` |

Exact pins, URLs and sha256 digests are in [`versions.env`](versions.env); the
last install result is in `.tools/logs/install-status.txt` (workspace-local, not
committed).

## Files

| File | Purpose |
| --- | --- |
| `versions.env` | single source of pins: versions, URLs, sha256, timeouts |
| `install.sh` | installs/reinstalls the nightly toolchain and cargo-fuzz into `.tools/`; per-step logs under `.tools/logs/` |
| `fuzz.sh` | cargo-fuzz run for `url_policy` and `import_text`; 10 s each by default, seeds in `fuzz/corpus/` |

## Usage

```bash
# One-time install. Network is needed; the nightly and cargo-fuzz are cached
# under .tools/ (each download timeout defaults to 300 s, override with
# DOWNLOAD_TIMEOUT=120 ...).
scripts/fuzz/install.sh
scripts/fuzz/install.sh --force    # redownload/reinstall

# Run the targets
scripts/fuzz/fuzz.sh               # 10 s per target
FUZZ_TIME=30 scripts/fuzz/fuzz.sh  # longer local run
scripts/fuzz/fuzz.sh url_policy    # one target
```

`fuzz.sh` writes working state only under the workspace:
`.tools/target/fuzz`, `.tools/fuzz-corpus/`, `.tools/cache`, `.tools/tmp` and
`fuzz/artifacts/`. The committed seeds live in `fuzz/corpus/`.

## CI wiring

`.github/workflows/ci.yml` has a `fuzz` job that caches the pinned `.tools/`
fuzz toolchain under key
`fuzz-tools-<os>-<hash of scripts/fuzz/versions.env>`, installs it with
`scripts/fuzz/install.sh`, and runs a 5 s-per-target smoke step. A crash writes
to `fuzz/artifacts/` and fails the job.

## Notes / troubleshooting

* **cargo-fuzz needs a nightly toolchain**: `fuzz.sh` exports
  `RUSTUP_HOME`, `CARGO_HOME`, `RUSTUP_TOOLCHAIN` and PATH for you.
* **Network is slow/unavailable**: each step has `DOWNLOAD_TIMEOUT` (default
  300 s) and `BUILD_TIMEOUT` (default 300 s); a failed step records the exact
  failing command in `.tools/logs/install-*.log`. Rerun later; verified
  downloads are cached in `.tools/downloads` by sha256.
