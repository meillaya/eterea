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
| `idx_media_analysis_hue` | `(hue, lightness)` for the gallery page query |

`gallery_page(offset, limit)` orders `(hue IS NULL) ASC, hue ASC, lightness ASC,
media_id ASC` and joins `media` for the display URL. Only analysed media
appears: a tile with no palette cannot be placed in an ordered spectrum, and
including it would make the page order depend on how much of the pass has
finished.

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

- Masonry: Rune has no masonry or grid primitive, so `eterea_logic::masonry`
  computes each tile's `[x, y, w, h]` and the view places it with
  `El::absolute`. A tile joins whichever column currently ends highest, so the
  hue sequence reads left to right down the page.
- Aspect ratios come from `media.width`/`media.height`, clamped to
  `0.6..1.8`; unknown sizes fall back to a square.
- Columns come from the window width (one per ~280 pt, 2–6); `[`/`]` set an
  explicit count from 1 to 8 for the session. The layout is recomputed when the
  width or count changes, and the image-demand pass reuses the same geometry so
  only tiles within a screen above and two below the viewport are requested.
- Pagination: `GALLERY_PAGE = 60` tiles; `on_at_bottom` loads the next page.
- Click a tile to open its post. The bookmark is loaded by id and replaces the
  in-memory feed page; Back returns to the gallery at its previous scroll
  offset.
- Mono images sort after the spectrum; the header shows the analysed count and
  the `hue → mono` order.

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
