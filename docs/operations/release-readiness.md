# Release readiness

Status: **draft release candidate**, not a public release.

The archive path, the Rune shell, the release workflow and the local test gates
run locally. The desktop is rendered headlessly for the UI matrix; a live
graphical session and a GitHub-hosted release dispatch are still unproven.

## Local gates

```bash
devenv shell -- cargo test --workspace
devenv shell -- cargo build -p eterea-desktop --release
bash scripts/fuzz/fuzz.sh
python3 scripts/validate-github-workflows.py
python3 scripts/test_validate_github_workflows.py
python3 scripts/check-doc-links.py README.md 'docs/**/*.md'
```

| Gate | Evidence | Limit |
|:---|:---|:---|
| Workspace tests | `cargo test --workspace` passes on the reference host. | Host toolchain has no rustfmt or clippy; devenv supplies them. |
| Fuzzing | `scripts/fuzz/fuzz.sh` passes the URL and import targets. | Short smoke window, not a security proof. |
| UI matrix | Headless captures and accessibility-tree checks in `verification/ui/`; the committed matrix has 18 script cases and the committed manifest records 136 captures (24 script) with image and tree hashes. Reference run 2026-12-27: 136/136 image and tree goldens matched, copy-lint 0 errors, two clipping warnings in `scene/keys/960x640` (the 713 pt key sheet exceeds the 640 pt window). | Software Vulkan (lavapipe); interaction flows are script-captured, not exhaustively driven; `--strict` fails the two key-sheet cases. |
| Draft release workflow | YAML validates; builds and packages `eterea` with bundled non-GPU runtime libs, icons, desktop entry and checksums; direct ELF and launcher pass fresh-Xvfb `--snap/--tree` and process smokes. | No GitHub-hosted run has been observed. The artifact is unsigned. |

## Known gaps

- HLS/DASH playback and live X sync are not shipped.
- Video audio and frames need `ffmpeg`/`ffplay` on `PATH`; ffmpeg is trusted.
- The release tarball is unsigned and has no package-manager installer.
- A live desktop screenshot on the target display has not been captured in this
  workspace; the packaged binary is verified under Xvfb/lavapipe instead.
- The bundle relies on the host glibc (2.39+) and GPU stack, like an AppImage.

## Release checklist

1. Run the local gates above on the tag commit.
2. Run `bash scripts/ui-harness.sh` after generating the binary.
3. Run `bash scripts/package-linux-release.sh` and
   `scripts/smoke-linux-bundle.sh dist/eterea-* --snap --tree --icd <lavapipe.json>`.
4. Dispatch the tag workflow and compare the uploaded artifact checksum with
   `SHA256SUMS.txt`.
5. Open the app on a graphical session, import a fixture, and walk the manual
   checks in `docs/development.md`.
6. Replace this page's status line only when those steps pass.
