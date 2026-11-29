# Semantic search: proposal and measured utility

Status: **proposal, no shipped behaviour**. This document records what
EmbeddingGemma 2 and two sibling local-first bookmark readers suggest for
eterea, and what an experiment on the maintainer's 11,813-post live archive
measured. It is the input to a go/no-go decision, not a release note.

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

What the per-query comparison showed:

- **Six of the ten natural-language queries returned nothing from FTS5** because
  the current grammar requires every typed term and its prefix to be present:
  `how to get better at drawing` needs "how", "to", "get", "better" and
  "drawing"; `Rust memory safety` needs "safety", which almost no post has
  alongside the other two. Semantic search returned plausible posts for all six
  (a transcription of a recipe, a video on Rust memory layout, drawing posts).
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
  default. Storage at 256 dimensions is 12 MB for the live archive, query cost
  is about 65 ms on CPU, and the hybrid ranking is strictly additive. The cost
  is the model: 1.5 GB on disk and a one-time indexing pass of about 17 minutes
  for 11.8k posts. A 270M text-only export (ONNX int8 or GGUF) is the deployment
  candidate; the full multimodal checkpoint is not.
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
2. Schema v9: `bookmark_embeddings(bookmark_id TEXT PRIMARY KEY, model TEXT,
   dim INTEGER, vector BLOB NOT NULL, indexed_at INTEGER)` with the model id and
   dimension recorded so a model change re-indexes instead of mixing spaces.
   Vectors are 256d normalised `f32` (12 MB at 11.8k) or `i8` (3 MB); start
   with `f32`, keep `i8` as a storage decision once the model choice is fixed.
3. A background indexer, progress in the existing status line, resumable:
   only posts without an embedding for the current model are encoded; deletes
   cascade (the FK does it). Index only text fields that search already covers.
4. Query path: keep the FTS5 path as the fast/primary; when the reader enables
   semantic search or types `emb:`, encode the query, run the brute-force cosine
   scan (1-2 ms at this scale), and fuse with RRF (k = 60) before the existing
   paging. The `emb:` operator from Xray composes with the query syntax added in the same
   change: `emb:"daily sketch practice" author:ada`.
5. A minimum-similarity floor so a query with no semantically close post shows
   "no matches" rather than the least-bad ten; Xray makes this a setting and
   this design should too.
6. Explainability: a result card that came only from the semantic side says so
   (or at least does not claim a text match); highlight terms only on text hits.

## Open questions

- Which runtime: `ort` (ONNX Runtime, a dynamic library next to the binary) vs
  llama.cpp's embedding path vs `candle` (pure Rust, but Gemma 4 support is
  young). The ONNX community export `onnx-community/embeddinggemma-2-ONNX`
  exists; the text-only subset and int8 quantization need validation.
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

## References

- `google/embeddinggemma-2`: <https://huggingface.co/google/embeddinggemma-2>,
  technical report <https://arxiv.org/abs/2610.37364>.
- Xray: <https://github.com/alexeyalbert/Xray> (`EmbeddingsManager.swift`,
  `SQLiteManager.swift`, `SearchOperator.swift`).
- index-n2: <https://github.com/refractionweb/index-n2>.
