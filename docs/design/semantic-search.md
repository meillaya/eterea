# Semantic search: text and image retrieval

Status: **implemented behind the `semantic` feature; the Nix package ships it
enabled.** Schema v10 carries `post_embeddings`, `embedding_queue`,
`media_embeddings` and `media_embedding_queue` (with triggers on `bookmarks`,
`quoted_tweets` and `media`), `Database` stores, loads and ranks vectors and the
desktop fuses FTS5, text vectors and image vectors through RRF. Two local
models run through ONNX Runtime: an int4 EmbeddingGemma 2 text tower
(`src/backend/src/semantic_model.rs`) and int8 SigLIP 2 text and vision towers
(`src/backend/src/siglip_model.rs`). `eterea-cli embedding-index` and
`media-embed` fill the queues (`--fetch` opts into downloading missing images);
`semantic-search` and `image-search` print rankings; a semantic build's header
search field carries a `semantic` chip (the palette's `semantic search` row is
the same toggle) that switches the feed's retrieval, and the tag sheet's
suggestions read the same text index. Default (no-feature) builds do not
compile either model. The feature statically links ONNX Runtime: a release-fast
desktop build grows from 36 MiB to 63 MiB, plus about 207 MB of text-model files
and 394 MB of SigLIP files.
This document records what EmbeddingGemma 2 and two
sibling local-first bookmark readers suggest for eterea, and what an experiment
on the maintainer's 11,813-post live archive measured.

## Why consider it

eterea's search is FTS5: a reader finds a post when the words they type appear
in the post, its note, its quoted post, its media alt text, its links, its
tags or its author. That is fast, exact and honest about why a result matched.
It cannot help with a query that shares no words with the post ("how do I get
better at drawing" for a post about daily sketch practice), which is the gap the
sibling projects below close.

- **Xray** (Swift, macOS) generates text and image embeddings on-device with
  MLX (`Qwen3-Embedding-0.6B-8bit`, `Qwen3-VL-Embedding-2B-8bit`), stores them
  as normalised float BLOBs in the same SQLite file (`text_embedding`,
  `text_embedding_normalized`, `img_embedding`), and searches them with a
  CPU-based brute-force cosine scan ("no virtual tables needed") over a
  configurable minimum similarity. Semantic search is another operator next to
  the text operators (`emb:`, `--emb:`, `img:`, `--img:`), so a query can mix
  an exact filter with an idea.
- **index-n2** (TypeScript) is the strict-cache sibling: it treats the source
  data as read-only and keeps every derived thing — thumbnails, Lab colour
  palettes, a pHash dedup index, settings — in its own rebuildable directory.
  Two GUI-original features are worth stealing later: image duplicates by 64-bit
  pHash with a 9-bit Hamming radius, and a dominant-palette colour filter
  matched population-weighted in Lab D65.
- **EmbeddingGemma 2** (Google DeepMind, Apache-2.0) is one open model that maps
  text, images, video and audio into one 768-dimensional space: a 270M text
  backbone (130M transformer + 140M embedder) plus selectively loadable 170M
  vision and 300M audio encoders. It supports Matryoshka truncation to 128, 256
  and 512 dimensions, task prefixes for asymmetric retrieval
  (`task: search result | query: …` for queries, `title: none | text: …` for
  documents), and an 8K context.

## Experiment on the live archive

- Corpus: 11,813 bookmarks from the maintainer's archive, flattened to post
  text plus note, quoted-post text, tags and media alt text (median 146
  characters, p95 745, longest 20,377).
- Model: `google/embeddinggemma-2`, float32 on 8 CPU threads, 160-token
  documents, MRL truncated to 256 dimensions and renormalised; queries use the
  `SearchQuery` prefix.
- Baseline: the app's own FTS5 query (every term quoted as a prefix, ANDed,
  `bm25` order) against the same database.
- Compared: top-10 overlap, top-3 contents, and a reciprocal-rank-fusion hybrid
  (k = 60).

Measured cost (this host, 8 CPU threads, float32):

| Measurement | Result |
|:---|--:|
| Indexing throughput | 7.8-16.3 posts/s per chunk; 10,313 posts in 903 s, about 17 min for 11,813 |
| Query encoding | 65 ms median steady state, 120 ms including the first call |
| Cosine scan, 11,813 x 256 float32 | about 1.4 ms |
| Cosine scan, 100,000 x 256 float32 | about 2.4 ms |
| Cosine scan, 100,000 x 768 float32 | about 8.2 ms |
| Index size, 768d float32 | 36.3 MB |
| Index size, 256d float32 | 12.1 MB |
| Index size, 256d int8 | 3.0 MB |
| Model download, BF16 | 1.5 GB (740M parameters) |

The full checkpoint is not what a release would ship. A second measurement
on the same host used an ONNX int4 export of the text tower (ONNX Runtime
1.32, CPU execution provider, 8 intra-op threads; 16 threads halved
throughput):

| Measurement | Result |
|:---|--:|
| Text tower on disk, int4 | 174 MB (weights, graph and tokenizer) |
| Query embedding, batch 1 | 18.7 ms mean, 20.1 ms p95 |
| Bulk indexing | 17.0 docs/s at batch 8 |
| Backfill of the live archive | about 11.6 min at the short-text benchmark; 25 min 33 s measured through the shipped pipeline |
| Backfill at 100k posts | about 1.6 hours (extrapolated) |
| Cosine scan, 11,813 x 768 float32 | 5.2 ms median, p95 10.0 |
| Cosine scan, 100,000 x 768 float32 | 16.6 ms median, p95 22.0 |
| RSS while loaded | about 250-300 MB |
| Corpus shape | 61.3 tokens per post including the prefix |

The ONNX graph already returns the pooled, projected and L2-normalised
`sentence_embedding` (768d), so the Rust side is tokenize, run and store.

The shipped pipeline measured on the same archive: `embedding-index` filled all
11,813 bookmarks in **25 min 33 s (7.7 posts/s)** at batch 16, with the
256-token cap and note/quote/tags text. That is slower than the short-text
17 posts/s benchmark above because those documents were about 61 tokens; the
long tail and the larger batches cost throughput. `semantic-search` (query
encoding plus the fused ranking) measured **956.7 ms on the first call** (model
and matrix load) and **47.6 ms on the second**, because the desktop service now
caches the decoded 36 MB matrix and reloads it only when the stored index
fingerprint changes. The CLI reloads per process, so a single `semantic-search`
invocation stays around 190 ms. At 100k posts the cached matrix is about
307 MB (or 102 MB at 256d), which is the point where an ANN index or a
disk-backed scan becomes worth revisiting.

The per-query comparison used the full float32 model against the app's FTS5
baseline:

- **Six of the ten natural-language queries returned nothing from FTS5** at the
  time of the experiment, because the grammar required every typed term and its
  prefix to be present: `how to get better at drawing` needed "how", "to",
  "get", "better" and "drawing"; `Rust memory safety` needed "safety", which
  almost no post has alongside the other two. Semantic search returned plausible
  posts for all six (a transcription of a recipe, a video on Rust memory layout,
  drawing posts). The grammar has since learned stopword dropping and
  one-missing-term relaxation for three or more bare terms, which took the same
  ten queries from four with results to eight; the remaining gap is ranking
  quality rather than zero results, and the semantic case now rests on the
  different ordering rather than on recall alone.
- Where FTS5 did return results, they were exact and often better than
  semantic: a distinctive film title or a product name is still a text match.
  Top-10 overlap was 0/10 for nine queries and 1/10 for one, which is the
  expected shape: the two rank different things.
- Semantic search also produced clearly wrong neighbours when the archive has
  nothing close: `what causes inflation` returned unrelated posts with top
  similarity 0.70. A similarity floor is mandatory, not optional.
- Top-1 similarity across the ten queries ranged 0.70-0.88. A floor near 0.72
  would have suppressed the worst query while keeping the useful ones, but the
  right value is archive- and model-dependent and belongs in settings, as Xray
  does it.
- The hybrid (RRF, k = 60) kept FTS5's exact hit and still surfaced the
  semantic answers; on this sample it never did worse than either list alone.

## Verdict

- **Text semantic search shipped as an opt-in index**, not a replacement. The
  deployment shape is the int4 ONNX text tower: 174 MB on disk, about 19 ms per
  query, about 12 minutes to index the live archive, and 36 MB of vectors at 768
  dimensions. Keep 768 dimensions rather than the 256d MRL truncation: the 24 MB
  saved is not worth the accuracy loss now that the model fits on disk.
- **Do not make it the default search.** FTS5 is exact, instant, dependency-free
  and already ships. Semantic results are worse at returning the post a reader
  can name from memory, and a false-positive "similar" result undermines trust
  in a local archive.
- **Image embeddings shipped next to the text index** (measured section below):
  the vision tower indexes the cached media once, and the text tower's query
  vector lets a reader find a post by what its image shows. This closes the gap
  alt text left: only 409 of 12,084 image rows carried any.
- **Multimodal/audio embeddings are out of scope** for a bookmarks reader;
  video and audio posts are read by title and poster, not by content.

## Proposed shape for eterea

1. A `semantic` cargo feature, off in plain `cargo build` and on in the Nix
   package. The model is never downloaded automatically. A settings action
   explains the size, asks for the download, and stores the model under the
   platform cache directory with a checksum.
2. Schema v9 keeps vectors in a side table, not on `bookmarks`, so imports and
   backups do not carry them and a model change can drop them:
   `post_embeddings(bookmark_id TEXT PRIMARY KEY REFERENCES bookmarks(id) ON
   DELETE CASCADE, model TEXT NOT NULL, dim INTEGER NOT NULL, vec BLOB NOT
   NULL)` plus `embedding_queue(bookmark_id TEXT PRIMARY KEY, queued_at INTEGER
   NOT NULL)`. Vectors are 768d normalised `f32` (36.3 MB at 11.8k, 307 MB at
   100k). Triggers on `bookmarks` and `quoted_tweets` enqueue the id, which
   reuses the pattern that already keeps FTS5 in sync and makes the queue the
   cursor; a version string in `model` invalidates every vector on a model
   change.
3. A background indexer in the existing store actor: drain the queue in batches
   of 8, write vectors, delete queue rows, show progress in the status line.
   Pause on hidden/idle; deletes cascade. Index only the text fields search
   already covers, one vector per post rather than one per field.
4. Query path: keep the FTS5 path as the fast/primary; when the reader enables
   semantic search or types `emb:`, encode the query, run the brute-force cosine
   scan (5 ms at this scale), and fuse the union of FTS5 `bm25` top-200 and
   vector top-200 with RRF (k = 60). Apply tag/author/date/favorite facets in SQL
   before the union, and materialise the ranked `(score, id)` list per query so
   paging stays deterministic. The `emb:` operator from Xray composes with the
   query syntax added in the same change:
   `emb:"daily sketch practice" author:ada`.
5. A minimum-similarity floor so a query with no semantically close post shows
   "no matches" rather than the least-bad ten. Do not copy Xray's 0.76: that
   value belongs to Qwen3-Embedding-0.6B and will not transfer to this model's
   score distribution. Calibrate on this archive (about 20 queries against 200
   random posts, take the elbow of the histogram) and keep the value in
   settings, with a debug overlay while tuning.
6. Explainability: a result card that came only from the semantic side says so
   (or at least does not claim a text match); highlight terms only on text hits.

## Shipped: image search with SigLIP 2

### The model and its storage

- Export: `google/siglip2-base-patch16-224` converted to int8 ONNX. Text tower
  283 MB, vision tower 95 MB, tokenizer 34 MB — 394 MB under
  `~/.cache/eterea/models/siglip2-base-patch16-224-int8/`. Both towers return a
  768-d `pooler_output` in one shared space, L2-normalised at read time, so
  cosine similarity is a dot product.
- The app loads only the text tower, lazily, on the first semantic query. A
  missing export leaves the image list empty instead of failing the feed; the
  vision tower is only loaded by the CLI index pass.
- Schema v10 stores `media_embeddings(media_id, model, dim, vector BLOB,
  indexed_at)` and `media_embedding_queue(media_id, queued_at)`; triggers
  enqueue new media and deletes cascade. At 11,804 posts and 12,250 indexed
  images the text and image vector tables measure 36.3 MB and 37.6 MB.
- Image input: shortest edge scaled to 224, centre crop, RGB in 0..1; the
  preprocessor normalisation (mean/std 0.5) folds into the CHW −1..1 tensor.
  Text input: the tokenizer's fixed 64 tokens, pad id 0, `<eos>` suffix; SigLIP's
  text tower has no attention mask.

### The index pass

Measured on the 11,804-post live archive (8 threads, CPU):

| Measurement | Result |
|:---|--:|
| Indexed images | 12,250 of 13,151 media rows (901 dead, 403 or hot-link failures dropped) |
| Throughput, serial fetch | 2.6 images/s |
| Throughput, 8 fetch workers and original-URL fallback | 12-16 images/s |
| Full pass, remaining queue | 3,424 images in 284 s |
| Decode, centre-crop 224² | 6.6 ms/image |
| Vision inference, batch 1 | 59-69 ms/image |
| Vision inference, batch 8 | 83 ms/image (batch 1 is faster) |

`media-embed --fetch` is opt-in and bounded: a failed fetch leaves the row
queued until the pass drops it, and search itself never touches the network.

### Retrieval and fusion

The query's text-tower output joins a brute-force cosine scan over the image
vectors. Media hits collapse to posts first (a post's best image sets its
rank), then three rankings fuse by RRF (k = 60): keyword 1.0, text vectors 2.0,
image vectors 1.0. The image list is empty — never fatal — when the model or the
index is missing. Measured: `image-search` on the full index takes 1.4 s
including the one-time 283 MB model load; the scan over 12,250 × 768 vectors is
about 2 ms.

Quality on the live archive: "a book cover with a red maze" ranks the Red
Labyrinth cover first (0.159, media 474), then other books and sketches;
"typography poster" and "city at night" return plausible first hits. The
model-gated app test proves a post with no matching words is surfaced by its
image alone through `semantic_page`.

Image hits below 0.10 cosine are not offered to the fusion. Measured on the
live archive with eight related and four unrelated queries (top-9 scores):
related tops land at 0.117-0.159, unrelated tops at 0.097-0.118, and every list
has a 0.09 tail. SigLIP's absolute baseline is high and compressed, so the
floor trims the tail (3 of 72 plausible top-9 hits and 9 of 36 unrelated ones)
without cutting a good top result; the 1.0 RRF weight, not the floor, is what
keeps image-only evidence below text matches.

### Matched by image

A card says `matched by image` (mono 9.5, accent, after the handle) when the
image ranking puts the post **ahead of both text rankings**: its image rank is
strictly better than its text-vector rank and its keyword rank, or those lists
do not contain it at all. A post the text sides also place higher stays a text
match even when the image list contains it, and a post the image list does not
rank gets no label. The header-byline position keeps it quiet: it is provenance,
not a badge.

Measured on the live archive: "a book cover with a red maze" labels 3 of its
48-item page (image rank 7 vs text rank 124, image 43 vs text 141, …) and
"a painting of a woman in blue" labels 6 (image rank 2 vs text 16 first); the
screenshot proof is the @mazaratus "Daily artwork" card, a blue portrait the
text did not rank. Queries where the text towers are strong ("a photograph of a
city at night", "a typography poster") label nothing, which is the honest
answer: those cards are text matches too. The rule lives in `semantic_page`
next to the fusion, and the `image_only_scan` ignored test prints the page's
ranks for a real archive.

### Installing the models

`eterea-cli model-install` fetches both local search models, three pinned files
each, from their public ONNX exports:

| Model | Repository | Files | Size |
|:---|:---|:---|--:|
| image: SigLIP 2 int8 | `onnx-community/siglip2-base-patch16-224-ONNX` | text tower, vision tower, tokenizer | 393.3 MiB |
| text: EmbeddingGemma 2 int4 | `onnx-community/embeddinggemma-2-ONNX` | `onnx/model_q4.onnx`, `onnx/model_q4.onnx_data`, tokenizer | 197.1 MiB |

Each file is checked against its pinned size and SHA-256 and only then renamed
into the model cache; a changed upstream or a truncated download is refused
instead of being installed under the shipped model name. `--siglip` / `--text`
narrow the install (no flag installs both), `--dry-run` prints the plan and
`--force` re-downloads. `scripts/install-semantic-model.sh` is the thin wrapper
for a fresh machine. Settings has a row per model: `search model` (`install`
when missing) and `text model`, each with its own install action and
`installing…` while its child runs; completion reports
`image model installed · image search is on` or
`text model installed · text search is on`. The app never downloads a model on
its own.

Measured: a fresh directory installed the 3 SigLIP files (393.3 MiB) in 32.6 s
(debug CLI) and the 3 EmbeddingGemma files (197.1 MiB) in 6.5 s with the
release CLI (15.8 s debug); every digest matched the installed copy. `ETEREA_SIGLIP_DIR` and `ETEREA_GEMMA_DIR` override the
destinations for both the installer and the app; the text path also honours
`ETEREA_EMBED_MODEL` / `ETEREA_EMBED_TOKENIZER` for file-level overrides.

### Tag suggestions and the hashtag bridge

The tag sheet asks the archive for suggestions for the post it edits: body
hashtags the post's tags do not carry (rules), then tags of the 32 nearest
tagged posts out of the 64 nearest neighbours in the text index, weighted by
similarity (neighbours). A neighbour counts only when it is within 0.05 of the
closest one and never below 0.70 cosine: measured over 65 sampled posts, the
median closest neighbour scores 0.814 and the median 32nd scores 0.762, so the
old 0.25 absolute floor filtered nothing at all on this corpus. Rule chips use
the accent colour, neighbour chips are muted, and a reader presses one to apply
it — nothing is ever applied automatically.

The Settings maintenance row `hashtags | bridge into tags` (palette
`sync hashtags`, CLI `tags-bridge`) adds every body hashtag as a tag across the
archive in one transaction: existing tag names match case-insensitively and are
reused, new names are created, `tags_text` is rebuilt so search follows, and
the pass is idempotent. Measured on the live archive: 323 posts gained 629
links and 383 new tag names; the second pass planned nothing. The bridge is
deterministic and additive: it never removes a tag.

## Open questions

- The runtime is `ort`, statically linked; the Nix package builds the semantic
  feature, so packaging is settled on this host. A release that must avoid the
  27 MiB ONNX Runtime growth still needs the `load-dynamic` experiment against a
  nixpkgs `onnxruntime`.
- int4 text quality on this archive is measured only qualitatively (ten probe
  queries); the archive's own recall should be checked before the quantization is
  treated as final.
- The `matched by image` rule is dominance, not the older "only in the image
  list" test: on this archive the text towers place nearly every strong image
  hit somewhere in their top 200, so the strict test labelled almost nothing.
  The wall filter uses the image list alone and is calibrated on a handful of
  queries; a wider query set should confirm its relative 0.03 margin.
- The tag-suggestion window is calibrated on 65 sampled posts (relative 0.05,
  absolute 0.70); a few hundred samples should confirm it, and a post with a
  tight cluster should suggest more tags than one with none.
- Whether the 256d text truncation is enough for this corpus, or 512d is worth
  the extra 24 MB. The model card reports about a 1% MTEB difference between 256d
  and 768d; the shipped index keeps 768d until that is measured.
- License and redistribution: EmbeddingGemma 2 and SigLIP 2 are Apache-2.0; the
  app ships without either model, and an install screen must say the licence.
- Re-indexing cost after a model update: the text pass is about 12 minutes per
  12k posts, the image pass about 16 minutes per 12k images; a reader with 100k+
  bookmarks needs GPU acceleration or a smaller model.

## Reproduce

The experiment scripts live outside the repository in `.work/semantic/`
(`build_corpus.py`, `embed_chunks.py`, `merge_eval.py`). They read the live
database through SQLite's backup API (never locking the app), download the model
to a local HF cache, and write the corpus, vectors and result log there. They
are deliberately not in `scripts/`: nothing in the build is allowed to reach the
network, and an experiment that downloads 1.5 GB is not a workspace command.

The storage path can be exercised with precomputed vectors, without a model, on
a copy of an archive:

```bash
cp ~/.local/share/eterea/bookmarks.db /tmp/eterea-copy.db
export ETEREA_DB=/tmp/eterea-copy.db
eterea-cli embedding-status semantic-256      # pending count after the v9 backfill
eterea-cli embedding-import semantic-256 vectors.jsonl
eterea-cli embedding-search semantic-256 query.json
eterea-cli hybrid-search semantic-256 query.json "kanji"
```

Measured on the 11,813-post archive copy with 256d vectors: import 3.6 s,
vector search 18.8 ms, hybrid search 17.9 ms in a release build (a debug build
is about 166 ms, which is why the CLI is not the interface). Each JSONL line is
`{"bookmark_id": "...", "vector": [ ... ]}`; the query file is
`{"vector": [ ... ]}`.

The shipped app reads the SigLIP export from
`~/.cache/eterea/models/siglip2-base-patch16-224-int8/` (the two ONNX files and
the tokenizer) and the EmbeddingGemma export from
`~/.cache/eterea/models/embeddinggemma-2-onnx/`; install both with
`eterea-cli model-install` — Settings → media then reads `search model
installed · 393.3 MiB` and `text model installed · 197.1 MiB` — or point the
environment variables below at them. The command pipeline on the live archive (or a copy via `ETEREA_DB`):

```bash
eterea-cli embedding-index                  # fill the text queue
eterea-cli media-embed --fetch --batch 1    # fill the image queue, opt into downloads
eterea-cli media-status                     # indexed vs pending image vectors
eterea-cli image-search "a book cover with a red maze"
eterea-cli tags-bridge --dry-run            # plan the hashtag→tag pass
eterea-cli tags-bridge                      # apply it (idempotent)
```

Set `ETEREA_SIGLIP_DIR` / `ETEREA_SIGLIP_TEXT_MODEL` / `ETEREA_SIGLIP_TOKENIZER`
to point at another export; the app also reads them, which is how the harness
tests run without the cache copy. The model-gated tests are `#[ignore]`d and
need those paths: `cargo test -p eterea-core --features semantic text_query_ranks
-- --ignored`, and the end-to-end app test
`semantic_page_adds_posts_whose_image_matches_even_when_no_word_does` with
`--include-ignored`.

## References

- `google/embeddinggemma-2`: <https://huggingface.co/google/embeddinggemma-2>,
  technical report <https://arxiv.org/abs/2610.37364>.
- `google/siglip2-base-patch16-224`:
  <https://huggingface.co/google/siglip2-base-patch16-224>.
- Xray: <https://github.com/alexeyalbert/Xray> (`EmbeddingsManager.swift`,
  `SQLiteManager.swift`, `SearchOperator.swift`).
- index-n2: <https://github.com/refractionweb/index-n2>.
