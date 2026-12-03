# Offline media: a durable image vault

Status: **implemented.** The app keeps every image it fetches in a durable
`media-vault/` beside the archive, reads it before the bounded cache and the
network, and can preload the whole archive from the CLI. Schema is unchanged:
the vault is a byte store keyed by the same SHA-256 identity the cache uses, so
it needs no database rows and no migration.

## Why

The bounded cache (`~/.cache/eterea/media`, 256 MiB) is a performance layer:
it evicts the oldest entries, so an image fetched last month can be gone, and
"clear cache" is a safe, expected action. That trade is wrong for an archive
meant to be readable without a network. The vault is the opposite contract:
**once fetched, an image stays**. It is user data, not a cache: it lives in the
data directory beside `bookmarks.db`, is never evicted, and is removed only by
its own two-step clear.

## Design

- **Same entry format, on purpose.** One file per image under
  `media-vault/`, named by the 32-byte SHA-256 of `version || kind || NUL ||
  url` (no URL or handle in a file name). Each file carries magic, key digest,
  payload length and payload digest; reads verify key and payload, so a
  tampered entry is a miss, not bytes. Writes are atomic temp+rename. Reusing
  the format means the existing cache can be adopted by reading it through its
  verifier and re-inserting — no parallel format to keep correct.
- **Lookup order is vault → cache → network.** A vault hit never opens a
  socket. A cache hit is promoted into the vault on that view, so images
  fetched before the vault existed become permanent lazily. A network fetch is
  written to the vault first; the bounded cache is not written when a vault is
  configured, so bytes are never stored twice. A vault directory that cannot be
  opened degrades to cache-only behaviour; image loading never fails because of
  the vault.
- **What is stored** mirrors exactly the URLs the shell requests (shared
  derivation in `eterea-logic::media_url` and `eterea-logic::gallery`):

  | Surface | Kind | URL |
  |:---|:---|:---|
  | Feed / detail media | `image` | `name=large` rendition |
  | Wall tiles | `image` | `name=small` rendition |
  | Video / GIF poster | `poster` | poster or preview URL, large and small |
  | Author avatars | `avatar` | `_400x400` rendition |
  | Quote cards | `image` / `avatar` | quoted media preview and author avatar |

  The vault is images only: video files keep the separate bounded `VideoCache`
  and a video still needs its file for playback.
- **Removal is explicit.** Settings → media shows `offline  N images · size`;
  the first `clear` press names the count and the second deletes (four-second
  window). Clearing the bounded cache never touches the vault, and `--verify`
  is the read-only integrity report.
- **Commands.** `eterea-cli media-vault` prints status; `--fetch` preloads the
  archive with 8 connection-reusing workers and is resumable (stored entries
  are skipped); `--adopt-cache` moves the old bounded cache in without a
  download; `--verify` re-reads and verifies every entry; `--dry-run` reports
  the plan.
- **Wall thumbnails are derived from the vault.** `eterea-cli media-thumbs`
  decodes each analysed media row's vaulted bytes once and writes a bounded
  JPEG (512 px, quality 82) into `media-thumbs/` beside the vault; the wall
  then reads those instead of post-sized sources. The pass is resumable, runs
  on every core (12,241 thumbnails in 25.6 s, 477/s, 439.1 MiB on this
  archive), and reports a plan with `--dry-run`. Missing thumbnails are also
  made lazily on first view, so new media needs no pass. Settings → media
  shows `wall thumbnails N images · size`; the directory is derived and can be
  deleted at any time.

## Measurements

On the maintainer's live archive (11,802 posts, 13,150 media rows, debug
`eterea-cli` build, CPU; NVMe):

| Measurement | Result |
|:---|--:|
| Adopted the old 256 MiB cache | 2,530 images, 255.6 MiB payload in 26.25 s, 0 skipped |
| Planned targets after adoption | 28,782 missing of 31,116 request URLs (2,334 already stored; 2,350 after the probe) |
| Filled the archive | 27,221 images, 3.0 GiB stored in 427 s (63.7 images/s), 1,545 dead URLs failed |
| Final vault | 29,767 images, 3,331.2 MiB on disk (3.49 GB); plan now reads 29,571 stored + 1,545 dead |
| Verify pass, debug build | 29,767 images, 0 corrupt, 3.3 GiB in 157 s (21.2 MiB/s) |
| Bounded cache after adoption | 0 images, 0 B |

The release build's verifier reads the same 3.3 GiB at **178.9 MiB/s** (18.62 s),
so the debug number above is a compiler artifact, not the storage cost. The fill
used 8 fetch workers with connection reuse; the measured rate is the CDN's, not
the disk's. The 1,545 failures are dead media (deleted posts, expired
avatar renditions) plus the archive's `example.com` fixture rows; they are
retried on the next `--fetch` and never silently invented.

Offline proof: with the vault populated, an empty bounded cache
(`ETEREA_CACHE_DIR` to a fresh directory) and **no network at all**
(`unshare -rn`, a new network namespace), the shell rendered the feed with its
avatars, quote thumbnails and full-size post images, and the wall rendered
12,250 tiles from the small renditions. The same capture from the installed Nix
release binary is byte-identical to the debug one, so the shipped build is what
was proven. (`--snap`, 1440×900.) The same run
shows the settings rows: `offline  29767 images · 3331.2 MiB`,
`search model  installed · 393.3 MiB`, `text model  installed · 197.1 MiB`,
and `cache  0 B`.

The vault is a plain read of one verified file on a hit: the same cost as the
bounded cache lookup, plus the SHA-256 check (which the cache also does). No
network is opened on a vault hit.

## Limits

- No content dedupe: two URLs with identical bytes are two entries. The app
  requests each surface's own URL, and one extra entry is cheap compared with a
  content index.
- Failed URLs are retried on the next `--fetch`: there is no failure journal,
  and dead media (deleted posts, expired avatar renditions, fixture hosts like
  `example.com`) fail every time. `--verify` does not fetch.
- The vault is unbounded by design; the Settings row is the size readout. A
  very large archive can outgrow the disk, and the app then falls back to
  cache-only writes for new images rather than failing.
- Videos, HLS and streamed audio are not in the vault.
- Wall thumbnails are a second copy of every picture, smaller (439 MiB on this
  archive against 3.3 GiB of sources). They are derived, not user data: no
  import, no migration and no backup. A thumbnail of an image the vault never
  received is impossible; the wall falls back to the ordinary fetch path and
  makes the thumbnail on the next successful request.
