# Semantic search: proposal and measured utility

Status: **implemented behind the `semantic` feature; off in default builds.**
Schema v9 carries `post_embeddings` and `embedding_queue` (with triggers on
`bookmarks` and `quoted_tweets`), `Database` stores, loads and ranks vectors and
fuses them with FTS5 through RRF. The int4 ONNX text tower runs through ONNX
Runtime in `src/backend/src/semantic_model.rs`; `eterea-cli embedding-index`
fills the queue and `eterea-cli semantic-search` embeds a query and prints the
hybrid ranking; the desktop shell built with `--features semantic` gains a
`semantic search` palette toggle. Default builds do not compile the embedder
and ship unchanged. Remaining work is an in-app model download and settings
surface, facet-aware fusion, paging past the 200-candidate cap, and the
multimodal encoders. The feature statically links ONNX Runtime: a release-fast
desktop build grows from 36 MiB to 63 MiB, plus about 207 MB of model files.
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

- **Text semantic search is worth prototyping**, as an opt-in index, not a
  default. The deployment shape is the int4 ONNX text tower: 174 MB on disk,
  about 19 ms per query, about 12 minutes to index the live archive, and 36 MB
  of vectors at 768 dimensions. Keep 768 dimensions rather than the 256d MRL
  truncation: the 24 MB saved is not worth the accuracy loss now that the model
  fits on disk. The full BF16 multimodal checkpoint (1.5 GB plus a second vision
  graph) is not the first target.
- **Do not make it the default search.** FTS5 is exact, instant, dependency-free
  and already ships. Semantic results are worse at returning the post a reader
  can name from memory, and a false-positive "similar" result undermines trust
  in a local archive.
- **Image embeddings are a later step.** The vision encoder adds 170M
  parameters and needs decoded keyframes; eterea already caches media, but the
  index and the encode cost grow with media count, not post count.
- **Multimodal/audio embeddings are out of scope** for a bookmarks reader;
  video and audio posts are read by title and poster, not by content.

## Proposed shape for eterea

1. A `semantic` cargo feature, off by default and off in release artifacts.
   The model is never downloaded automatically. A settings action explains the
   size, asks for the download, and stores the model under the platform cache
   directory with a checksum.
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

## Open questions

- The runtime is chosen: `ort` with an int4 ONNX export. The open packaging
  question is how it meets Nix — `load-dynamic` against a nixpkgs
  `onnxruntime`, or a vendored shared library beside the release tarball's
  `lib/`. Both are testable; neither is prototyped.
- int4 quality on this archive is unmeasured. The published delta is small
  (about 0.4 MTEB points), but the archive's own recall should be checked
  before the quantization is accepted.
- Vision, later: key image vectors to `media.id`, never to a cache path (the
  media cache evicts by design), skip avatars and posters, and only walk images
  that were actually fetched. Only 409 of the 12,084 image rows carry alt text,
  which is the gap image embeddings would close.
- License and redistribution: the model card serves Apache-2.0; the app ships
  without the model either way, and the download screen must say the licence.
- Re-indexing cost after a model update: acceptable at 20 minutes per 12k posts,
  but a reader with 100k+ bookmarks needs GPU acceleration or a smaller model.
- Whether the 256d truncation is enough for this corpus, or 512d is worth the
  extra 24 MB. The model card reports about a 1% MTEB difference between 256d
  and 768d; measure on this archive before deciding.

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

## References

- `google/embeddinggemma-2`: <https://huggingface.co/google/embeddinggemma-2>,
  technical report <https://arxiv.org/abs/2610.37364>.
- Xray: <https://github.com/alexeyalbert/Xray> (`EmbeddingsManager.swift`,
  `SQLiteManager.swift`, `SearchOperator.swift`).
- index-n2: <https://github.com/refractionweb/index-n2>.
