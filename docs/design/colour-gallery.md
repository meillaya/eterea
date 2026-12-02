# Colour gallery and media palettes

Status: implemented, schema v10. The gallery is reachable from the command
palette (`gallery`), and its data comes from a separate, model-free pass over
the media cache.

## Why a palette rather than a model

The gallery only needs an ordering key per image, and hue is cheap: decode a
128 px thumbnail, run a median cut, convert the buckets to CIE Lab, and take a
chroma-weighted circular mean hue. No model files, no ONNX runtime, no GPU.
Image embeddings (SigLIP 2) remain a separate queue for *searching* images;
they are not needed to *sort* them.

Palette analysis therefore works in default builds, while the desktop binary
keeps its size. `media-index` is available in the `semantic` build of
`eterea-cli` because it shares the media cache and queue code, not because it
needs a model.

## Analysis

`eterea-logic::palette` holds the pure half:

- sRGB → linear → CIE XYZ (D65) → Lab.
- Median cut on the 128 px thumbnail, weighted by pixel count, keeping up to 12
  buckets.
- Hue is the circular weighted mean of the bucket hues; `MONO_CHROMA = 12`
  keeps near-greys out of the spectrum, so a mono image sorts after the hue
  range rather than at an arbitrary red.
- Lightness breaks ties inside a hue.

The decoder half is `eterea-media::analyse_image`: it returns the palette *and*
the image's intrinsic width and height. The size is filled into `media.width` /
`media.height` when the import carried none, so the masonry can keep the real
aspect ratio instead of cropping everything to a square. A size the import
already provided is never overwritten.

## Storage (schema v10)

| Object | Purpose |
|:---|:---|
| `media_analysis` | `media_id`, `hue`, `chroma`, `lightness`, `palette_json`, `analyzed_at`; cascade-deleted with the media row |
| `media_embeddings` | model-keyed image vectors, same contract as post vectors |
| `media_palette_queue` / `media_embedding_queue` | fed by triggers on media insert and on URL updates |
| `idx_media_analysis_hue` | `(hue, lightness)` for the wall's ordered read |

`gallery_snapshot()` reads the whole wall once and returns it plus the count of
chromatic tiles: `(hue IS NULL) ASC, hue ASC, lightness ASC, media_id ASC`,
joining `media` for the display URL and the post it belongs to (handle and
time) for the footer. It is not paged, because the wall cuts one ordered list
into columns and a page boundary would show as a seam; the read is about 1 MB
at 12k media. Only analysed media appears: a tile with no palette cannot be
placed in an ordered spectrum.

## Indexing pass

```bash
eterea-cli media-index                 # only images already in the cache
eterea-cli media-index --fetch         # opt in to downloading the rest
eterea-cli media-index --fetch --requeue-missing-dims
eterea-cli media-status
```

`--fetch` is the only path that touches the network: the same
`is_allowed_media_url`/`fetch_image_bytes` trust boundary as the reader, 32 MiB
per image, no cookies or referrer. Without it the pass is free and offline and
only uses bytes the reader has already seen. `--requeue-missing-dims` puts
already-analysed rows with no stored size back in the queue, so one more pass
can record their aspect ratio.

Failures are dropped from the queue rather than retried forever: a post that is
gone, an unsupported format, a 404. Roughly one in eight old media rows fails
this way on the reference archive, mostly from imported example data.

## Gallery

The wall is full-bleed: a fixed 40 pt route band (count left, column ruler
right), then the scrolling map from 96 to 796 in a 1280x820 frame. 24 pt inset
each side, 8 pt between tiles, 16 pt above the first tile, 24 pt below the last.
Tiles keep their intrinsic aspect ratio clamped between 0.62 and 2.2; only
panoramas and towers are cropped. No captions, badges or hover-only controls.

**One stream, not per-column bands.** The wall is a single list in hue order:
each tile joins the column that currently ends highest, so a screen holds tiles
with adjacent hues and scrolling walks the spectrum. The first version cut the
list into one contiguous run per column; that put the whole wheel on one screen
but every screen became a quilt of five far-apart colours, and the reader could
not tell what colour they were at. A vertical **spectrum rail** on the right
edge answers that: it paints the wall's real hue at each height (not a synthetic
ramp, so the colour under the thumb is the colour of the images beside it), its
thumb follows the scroll, and press or drag jumps anywhere in the stream. The band reads the hue
under the thumb (swatch + degrees, or `neutral`).

**Speed.** The wall's geometry (12k tiles) is built once per width, column
count, order or data change and cached in the shell; scrolling, selecting and
the image-demand pass reuse the same rectangles. The wall read runs in the
background after the first feed page lands, so opening the route costs no read.
The visible screen's images are queued before the margin's prefetch, and wall
tiles fetch the `name=small` rendition (about 22 KB against 60 KB for the
original; the lightbox still opens the full-size image).

**Thumbnails.** A grid decode should never touch a post-sized rendition. Each
wall tile is served from a derived store beside the vault (`media-thumbs/`):
the first request decodes the source, writes a bounded JPEG (512 px long edge,
quality 82) and every later request reads that file. `eterea-cli media-thumbs`
prebuilds the archive from vaulted bytes and is resumable (`--dry-run` reports
the plan); a missing thumbnail is also generated lazily on first view, so new
media needs no pass. Settings → media shows `wall thumbnails N images · size`.
The store is derived data: deleting it costs one decode per image and nothing
else.

Measured on the reference archive in the `release-fast` build (30-tile window,
two media workers): per-image worker time fell from a **13.01 ms median**
(source decode) to **0.63 ms** (thumbnail read + decode), a 20x per-image
speedup; a rapid eight-page scroll had every screen ready in **0.1 ms or less**
with thumbnails, against **155.9 ms** for the hardest screen without them (the
no-thumbnail run also failed to finish some screens before the next commit, so
its timer reset — the visible lag). The first screen still costs about 180 ms
after the wall read leaves layout and GPU upload: that part is not decoding.
Building the whole wall took 12,241 thumbnails in 25.6 s (477/s, 16 cores) and
439.1 MiB on disk (12,234 distinct files; a few URLs are shared).

**Image filter.** `f` opens a bar over the wall: the text is ranked against the
**image vectors only**, tile by tile, so a matching post cannot drag its other
pictures in. A tile joins when its score is within 0.03 of the best tile and at
least 0.11 (the feed's 0.10 floor plus one point): SigLIP's scores are compressed
(related tops 0.13-0.16, unrelated 0.10-0.12), so an absolute floor alone keeps
hundreds of average tiles while the relative margin keeps the coherent ones.
Type to filter live (120 ms debounce), `enter` keeps the filter and closes the
bar, `esc` clears it; the band then shows `image: <query> ×` and the count reads
`N of M`. The bar owns the keys like the palette, so typing cannot be lost to
focus. Measured warm queries in the installed Nix release: 12 tiles for "a
book cover with a red maze" in 75.9 ms, 28 tiles for "a photograph of a city at
night"; the first query in a process pays the one-time SigLIP text-tower load
(about 1.6 s) behind `searching images…`.

**Arrows.** `↑`/`↓` page the wall by 0.85 viewport (the reader expects Down to
scroll), while `j`/`k` keep walking the selection tile by tile and `h`/`l` cross
columns.

**Order.** Hue ↑ (default), hue ↓ or lightness, cycled by pressing the band's
`order` value or `s`, persisted in `settings.json` as `gallery_order`. The hue
orders keep the neutral section; the lightness order reads the whole archive
lightest first with no neutral rule. The cut is recomputed for the new order and
the wall returns to the top.

**Columns.** Five by default, 3–8 from the route band's 96 pt ruler (six stops,
click a stop; `[`/`]` step). The count persists in `settings.json` as
`gallery_columns`. A change re-cuts the wall and keeps the selected tile at the
same screen height.

**Selection.** One tile is always selected. `j`/`k` move down and up a column;
`h`/`l` pick the nearest tile by centre in the adjacent column; `↑`/`↓` page the
wall instead of moving the ring; `f` opens the image filter; `g g` first,
`G` last; the tile is revealed with a 24 pt margin, or its top when it is taller
than the viewport. The ring is a 2 pt accent wrapper two points outside the
tile, drawn under it (Rune has no outline on images). The footer's status slot
reads the focused tile's post, `@handle · 28 Nov 2026`.

**Open.** Click or Enter opens the post and its media at size: the bookmark is
loaded by id, the wall tile's URL is matched to the post's media list, and the
lightbox opens on that image. Back returns to the wall at the same scroll
offset and selection.

**States.** Under 400 ms of a wall read the band shows nothing extra and then
`loading`; a read failure shows `could not read the media index` and `retry`;
an archive with no analysed media shows `no saved media` and `back to feed`.

**Mounting.** Only tiles within one screen above and below the viewport are
built, keyed by media id, at their absolute rectangle; the map keeps the full
height so the scrollbar is stable. Scrolling updates a live value, so the poll
loop turns real movement into a commit: without that commit the wall keeps the
tiles it mounted at the previous offset, the reader scrolls into empty space,
and images only appear when another action forces a repaint. Images are requested at twice the column
width and go through the ordinary media queue, so the wall never starts a
second one; those requests carry the wall flag, so the worker serves the
bounded thumbnail instead of decoding the source rendition (see
**Thumbnails**). The stored image then draws from memory, so scrolling back over
a screen costs no decode.

The unmeasured section from the design (a `not measured` marker with a
`measure` action that runs the pass in-app) is not implemented yet: the CLI's
`media-index` fills the queue today, and a fresh archive shows the empty state
above.

## Measured (reference host, 2026-11-30)

| Measurement | Result |
|:---|--:|
| Palette analysis, cached bytes | tens of images per second, decoder-bound |
| Palette analysis with `--fetch` | about 4.4 images/s including download |
| Full pass over the reference archive | 13,170 media rows, ~1.2 GB downloaded |
| Storage per analysed image | palette JSON of ≤12 buckets, a few hundred bytes |
| Gallery first page query | single index scan, sub-millisecond |

The pass is resumable: every stored palette removes its queue row, so an
interrupted run continues where it stopped.
