//! eterea CLI - Command-line interface for bookmark management

use anyhow::{anyhow, Result};
use eterea_core::{Database, Ingester};
use std::path::{Path, PathBuf};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

fn main() -> Result<()> {
    // Initialize logging
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args: Vec<String> = std::env::args().collect();

    if args.len() < 2 {
        print_usage();
        return Ok(());
    }

    match args[1].as_str() {
        "ingest" => {
            if args.len() < 3 {
                eprintln!("Usage: eterea-cli ingest <file_path>");
                return Ok(());
            }
            let file_path = PathBuf::from(&args[2]);
            ingest_file(&file_path)?;
        }
        "search" => {
            if args.len() < 3 {
                eprintln!("Usage: eterea-cli search <query>");
                return Ok(());
            }
            let query = args[2..].join(" ");
            search_bookmarks(&query)?;
        }
        "stats" => {
            show_stats()?;
        }
        "embedding-status" => {
            let model = args
                .get(2)
                .cloned()
                .unwrap_or_else(|| DEFAULT_EMBEDDING_MODEL.to_string());
            embedding_status(&model)?;
        }
        "embedding-import" => {
            if args.len() < 4 {
                eprintln!("Usage: eterea-cli embedding-import <model> <vectors.jsonl>");
                return Ok(());
            }
            embedding_import(&args[2], Path::new(&args[3]))?;
        }
        "embedding-search" => {
            if args.len() < 4 {
                eprintln!("Usage: eterea-cli embedding-search <model> <query-vector.json>");
                return Ok(());
            }
            embedding_search(&args[2], Path::new(&args[3]))?;
        }
        "hybrid-search" => {
            if args.len() < 5 {
                eprintln!("Usage: eterea-cli hybrid-search <model> <query-vector.json> <text...>");
                return Ok(());
            }
            let text = args[4..].join(" ");
            hybrid_search(&args[2], Path::new(&args[3]), &text)?;
        }
        #[cfg(feature = "semantic")]
        "embedding-index" => {
            embedding_index(args[2..].iter().cloned())?;
        }
        #[cfg(feature = "semantic")]
        "semantic-search" => {
            semantic_search(args[2..].iter().cloned())?;
        }
        #[cfg(feature = "semantic")]
        "media-index" => {
            media_index(args[2..].iter().cloned())?;
        }
        #[cfg(feature = "semantic")]
        "media-status" => {
            media_status()?;
        }
        _ => {
            print_usage();
        }
    }

    Ok(())
}

fn print_usage() {
    println!("eterea CLI - Lightning-fast Twitter bookmarks manager");
    println!();
    println!("Usage:");
    println!("  eterea-cli ingest <file_path>  - Import bookmarks from CSV/JSON");
    println!("  eterea-cli search <query>      - Search bookmarks");
    println!("  eterea-cli stats               - Show database statistics");
    println!("  eterea-cli embedding-status [model]");
    println!("                                 - Show indexed and pending vectors");
    println!("  eterea-cli embedding-import <model> <vectors.jsonl>");
    println!("                                 - Load precomputed vectors (dev tooling)");
    println!("  eterea-cli embedding-search <model> <query-vector.json>");
    println!("                                 - Rank by vector similarity only");
    println!("  eterea-cli hybrid-search <model> <query-vector.json> <text...>");
    println!("                                 - Fuse vector and keyword rankings (RRF)");
    #[cfg(feature = "semantic")]
    {
        println!("  eterea-cli embedding-index [--model PATH] [--tokenizer PATH]");
        println!("      [--model-name NAME] [--limit N] [--batch N]");
        println!("                                 - Fill the embedding queue with the ONNX model");
        println!("  eterea-cli semantic-search [--model PATH] [--tokenizer PATH]");
        println!("      [--model-name NAME] [--limit N] <text...>");
        println!("                                 - Embed the query and print the hybrid ranking");
        println!("  eterea-cli media-index [--fetch] [--limit N] [--requeue-missing-dims]");
        println!("      - Build media palettes (and record pixel sizes) from cached images");
        println!("  eterea-cli media-status        - Palette and embedding queue counts");
    }
}

const DEFAULT_EMBEDDING_MODEL: &str = "embeddinggemma-2-int4-768d-v1";

/// `ETEREA_DB` points the CLI at a copy instead of the live archive, matching
/// the desktop app's test hook.
fn open_database() -> Result<Database> {
    match std::env::var_os("ETEREA_DB") {
        Some(path) => Ok(Database::open(Path::new(&path))?),
        None => Ok(Database::open_default()?),
    }
}

fn read_query_vector(path: &Path) -> Result<Vec<f32>> {
    let text = std::fs::read_to_string(path)?;
    let value: serde_json::Value = serde_json::from_str(&text)?;
    let array = value.get("vector").cloned().unwrap_or(value);
    let values = array
        .as_array()
        .ok_or_else(|| anyhow!("query vector must be an array or {{\"vector\": [...]}}"))?;
    values
        .iter()
        .map(|value| {
            value
                .as_f64()
                .map(|number| number as f32)
                .ok_or_else(|| anyhow!("query vector contains a non-number"))
        })
        .collect()
}

fn embedding_status(model: &str) -> Result<()> {
    let db = open_database()?;
    println!("model:   {model}");
    println!("indexed: {}", db.embedding_count(model)?);
    println!("pending: {}", db.pending_embedding_count()?);
    Ok(())
}

fn embedding_import(model: &str, path: &Path) -> Result<()> {
    let db = open_database()?;
    let reader = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut imported = 0usize;
    let mut skipped = 0usize;
    for line in std::io::BufRead::lines(reader) {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            skipped += 1;
            continue;
        };
        let id = value
            .get("bookmark_id")
            .or_else(|| value.get("id"))
            .and_then(|value| value.as_str());
        let vector = value.get("vector").and_then(|value| value.as_array());
        let (Some(id), Some(vector)) = (id, vector) else {
            skipped += 1;
            continue;
        };
        let values: Option<Vec<f32>> = vector
            .iter()
            .map(|value| value.as_f64().map(|number| number as f32))
            .collect();
        let Some(values) = values else {
            skipped += 1;
            continue;
        };
        match db.store_embedding(id, model, &values) {
            Ok(()) => imported += 1,
            Err(_) => skipped += 1,
        }
    }
    println!("imported {imported}, skipped {skipped}");
    Ok(())
}

fn print_scored(db: &Database, scored: &[(String, f32)]) -> Result<()> {
    for (rank, (id, score)) in scored.iter().enumerate() {
        match db.get_bookmark(id)? {
            Some(bookmark) => println!(
                "{:>2}. {:.3} @{} {}",
                rank + 1,
                score,
                bookmark.author_handle,
                bookmark.content.replace('\n', " ")
            ),
            None => println!("{:>2}. {:.3} {id} (missing)", rank + 1, score),
        }
    }
    Ok(())
}

fn embedding_search(model: &str, query_path: &Path) -> Result<()> {
    let db = open_database()?;
    let query = read_query_vector(query_path)?;
    let started = std::time::Instant::now();
    let hits = db.vector_search(model, &query, 10)?;
    println!(
        "vector search: {} hits in {:.1} ms",
        hits.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    print_scored(&db, &hits)
}

fn hybrid_search(model: &str, query_path: &Path, text: &str) -> Result<()> {
    let db = open_database()?;
    let query = read_query_vector(query_path)?;
    let started = std::time::Instant::now();
    let scored = db.hybrid_search_scored(text, model, &query, 10)?;
    println!(
        "hybrid search: {} hits in {:.1} ms",
        scored.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    print_scored(&db, &scored)
}

fn ingest_file(path: &Path) -> Result<()> {
    println!("📥 Ingesting bookmarks from: {}", path.display());

    let db = open_database()?;
    let ingester = Ingester::new();

    let start = std::time::Instant::now();
    let count = ingester.ingest_file(path, &db)?;
    let elapsed = start.elapsed();

    println!(
        "✅ Imported {} bookmarks in {:.2}s",
        count,
        elapsed.as_secs_f64()
    );
    println!(
        "⚡ Rate: {:.0} bookmarks/second",
        count as f64 / elapsed.as_secs_f64()
    );

    Ok(())
}

fn search_bookmarks(query: &str) -> Result<()> {
    let db = open_database()?;

    let start = std::time::Instant::now();
    let results = db.search(query, 20)?;
    let elapsed = start.elapsed();

    println!(
        "🔍 Found {} results in {:.2}ms\n",
        results.len(),
        elapsed.as_secs_f64() * 1000.0
    );

    for bookmark in results {
        println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        println!("👤 @{} ({})", bookmark.author_handle, bookmark.author_name);
        println!("📅 {}", bookmark.tweeted_at.format("%Y-%m-%d %H:%M"));
        println!("📝 {}", bookmark.content);
        if !bookmark.tags.is_empty() {
            println!("🏷️  {}", bookmark.tags.join(", "));
        }
        println!("🔗 {}", bookmark.tweet_url);
        println!();
    }

    Ok(())
}

fn show_stats() -> Result<()> {
    let db = open_database()?;
    let stats = db.get_stats()?;

    println!("📊 Database Statistics");
    println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
    println!("Total bookmarks: {}", stats.total_bookmarks);
    println!("Total authors:   {}", stats.unique_authors);
    println!("Total tags:      {}", stats.unique_tags);
    println!(
        "Date range:      {} to {}",
        stats
            .earliest_date
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        stats
            .latest_date
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    );

    println!("\n🏷️  Top Tags:");
    for (tag, count) in stats.top_tags.iter().take(10) {
        println!("  {}: {}", tag, count);
    }

    Ok(())
}

#[cfg(feature = "semantic")]
fn default_model_dir() -> std::path::PathBuf {
    eterea_core::semantic_model::default_model_dir()
}

#[cfg(feature = "semantic")]
fn document_text(bookmark: &eterea_core::Bookmark) -> String {
    let mut parts = vec![bookmark.content.clone()];
    if let Some(note) = &bookmark.note_text {
        parts.push(format!("note: {note}"));
    }
    if let Some(quoted) = &bookmark.quoted {
        if !quoted.content.is_empty() {
            parts.push(format!("quoted: {}", quoted.content));
        }
    }
    if !bookmark.tags.is_empty() {
        parts.push(format!("tags: {}", bookmark.tags.join(" ")));
    }
    parts.join("\n")
}

/// Fill the embedding queue with the local ONNX model. This is the runtime the
/// desktop toggle will reuse; the CLI is the way to run it without a window.
#[cfg(feature = "semantic")]
fn embedding_index(mut args: impl Iterator<Item = String>) -> Result<()> {
    let dir = default_model_dir();
    let mut model = dir.join("onnx").join("model_q4.onnx");
    let mut tokenizer = dir.join("tokenizer.json");
    let mut model_name = eterea_core::DEFAULT_MODEL.to_string();
    let mut limit: Option<usize> = None;
    let mut batch = 8usize;

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--model" => {
                model = std::path::PathBuf::from(
                    args.next().ok_or_else(|| anyhow!("--model needs a path"))?,
                )
            }
            "--tokenizer" => {
                tokenizer = std::path::PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow!("--tokenizer needs a path"))?,
                )
            }
            "--model-name" => {
                model_name = args
                    .next()
                    .ok_or_else(|| anyhow!("--model-name needs a value"))?
            }
            "--limit" => {
                limit = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--limit needs a number"))?
                        .parse()?,
                )
            }
            "--batch" => {
                batch = args
                    .next()
                    .ok_or_else(|| anyhow!("--batch needs a number"))?
                    .parse()?;
                if batch == 0 {
                    anyhow::bail!("--batch must be at least 1");
                }
            }
            other => anyhow::bail!("unknown embedding-index argument {other}"),
        }
    }
    if !model.exists() {
        anyhow::bail!(
            "model not found at {}; download onnx/{{model_q4.onnx,model_q4.onnx_data}} and tokenizer.json from onnx-community/embeddinggemma-2-ONNX",
            model.display()
        );
    }
    if !tokenizer.exists() {
        anyhow::bail!("tokenizer not found at {}", tokenizer.display());
    }

    let embedder = eterea_core::semantic_model::Embedder::load(&model, &tokenizer)?;
    let db = open_database()?;
    let started = std::time::Instant::now();
    let mut indexed = 0usize;
    loop {
        let pending = db.pending_embeddings(batch)?;
        if pending.is_empty() {
            break;
        }
        let mut ids = Vec::new();
        let mut texts = Vec::new();
        for id in pending {
            if let Some(bookmark) = db.get_bookmark(&id)? {
                ids.push(id);
                texts.push(document_text(&bookmark));
            }
        }
        if ids.is_empty() {
            break;
        }
        let vectors = embedder.embed_documents(&texts)?;
        for (id, vector) in ids.iter().zip(vectors.iter()) {
            db.store_embedding(id, &model_name, vector)?;
            indexed += 1;
        }
        if indexed % 64 < batch {
            let elapsed = started.elapsed().as_secs_f64();
            println!(
                "indexed {indexed} (pending {}) {:.1}s {:.1}/s",
                db.pending_embedding_count()?,
                elapsed,
                indexed as f64 / elapsed.max(0.001)
            );
            use std::io::Write;
            std::io::stdout().flush().ok();
        }
        if limit.is_some_and(|limit| indexed >= limit) {
            break;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "indexed {indexed} bookmarks as {model_name} in {elapsed:.1}s ({:.1}/s)",
        indexed as f64 / elapsed.max(0.001)
    );
    Ok(())
}

/// Embed a query with the local model and print the fused ranking.
#[cfg(feature = "semantic")]
fn semantic_search(mut args: impl Iterator<Item = String>) -> Result<()> {
    let dir = default_model_dir();
    let mut model = dir.join("onnx").join("model_q4.onnx");
    let mut tokenizer = dir.join("tokenizer.json");
    let mut model_name = eterea_core::DEFAULT_MODEL.to_string();
    let mut limit = 10usize;
    let mut query_parts = Vec::new();

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--model" => {
                model = std::path::PathBuf::from(
                    args.next().ok_or_else(|| anyhow!("--model needs a path"))?,
                )
            }
            "--tokenizer" => {
                tokenizer = std::path::PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow!("--tokenizer needs a path"))?,
                )
            }
            "--model-name" => {
                model_name = args
                    .next()
                    .ok_or_else(|| anyhow!("--model-name needs a value"))?
            }
            "--limit" => {
                limit = args
                    .next()
                    .ok_or_else(|| anyhow!("--limit needs a number"))?
                    .parse()?
            }
            other => query_parts.push(other.to_string()),
        }
    }
    if query_parts.is_empty() {
        anyhow::bail!("semantic-search needs a query");
    }
    if !model.exists() {
        anyhow::bail!("model not found at {}", model.display());
    }
    if !tokenizer.exists() {
        anyhow::bail!("tokenizer not found at {}", tokenizer.display());
    }

    let query = query_parts.join(" ");
    let embedder = eterea_core::semantic_model::Embedder::load(&model, &tokenizer)?;
    let embed_started = std::time::Instant::now();
    let vector = embedder.embed_query(&query)?;
    let embed_ms = embed_started.elapsed().as_secs_f64() * 1000.0;
    let started = std::time::Instant::now();
    let db = open_database()?;
    let scored = db.hybrid_search_scored(&query, &model_name, &vector, limit)?;
    println!(
        "semantic search: {} hits in {:.1} ms (query embedding {embed_ms:.1} ms)",
        scored.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    print_scored(&db, &scored)
}

#[cfg(feature = "semantic")]
fn media_cache_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("ETEREA_CACHE_DIR") {
        return std::path::PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        return std::path::PathBuf::from(dir).join("eterea");
    }
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(".cache/eterea")
}

#[cfg(feature = "semantic")]
fn media_display_url(row: &eterea_core::PendingMedia) -> Option<(&str, eterea_media::ImageKind)> {
    if row.media_type == "image" {
        Some((&row.url, eterea_media::ImageKind::Image))
    } else {
        row.poster_url
            .as_deref()
            .or(row.preview_url.as_deref())
            .map(|url| (url, eterea_media::ImageKind::Poster))
    }
}

/// Build media palettes (hue for the gallery) from cached images. `--fetch`
/// opts into downloading images that are not cached; without it the pass only
/// uses bytes the reader has already seen.
#[cfg(feature = "semantic")]
fn media_index(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut fetch = false;
    let mut limit: Option<usize> = None;
    let mut requeue = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--fetch" => fetch = true,
            "--requeue-missing-dims" => requeue = true,
            "--limit" => {
                limit = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--limit needs a number"))?
                        .parse()?,
                )
            }
            other => anyhow::bail!("unknown media-index argument {other}"),
        }
    }

    let db = open_database()?;
    let cache =
        eterea_media::DiskCache::open(eterea_media::DiskCacheConfig::new(media_cache_dir()))
            .map_err(|error| anyhow!("failed to open the media cache: {error}"))?;
    if requeue {
        let count = db.requeue_media_missing_dimensions()?;
        println!("requeued {count} analysed media rows with no stored size");
    }
    let started = std::time::Instant::now();
    let mut analyzed = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    'outer: loop {
        let pending = db.pending_media_palettes(64)?;
        if pending.is_empty() {
            break;
        }
        let mut progressed = false;
        for row in &pending {
            let Some((url, kind)) = media_display_url(row) else {
                db.drop_pending_media("media_palette_queue", row.media_id)?;
                failed += 1;
                continue;
            };
            let key = eterea_media::CacheKey::for_request(kind, url);
            let bytes = match cache.get(&key) {
                Some(bytes) => bytes,
                None if fetch => {
                    match eterea_media::fetch_image_bytes(url, eterea_media::MAX_INDEX_IMAGE_BYTES)
                    {
                        Ok(bytes) => bytes,
                        Err(_) => {
                            db.drop_pending_media("media_palette_queue", row.media_id)?;
                            failed += 1;
                            continue;
                        }
                    }
                }
                None => {
                    skipped += 1;
                    continue;
                }
            };
            match eterea_media::analyse_image(&bytes) {
                Ok(analysis) => {
                    db.store_media_analysis(
                        row.media_id,
                        &analysis.palette,
                        analysis.width,
                        analysis.height,
                    )?;
                    analyzed += 1;
                    progressed = true;
                }
                Err(_) => {
                    db.drop_pending_media("media_palette_queue", row.media_id)?;
                    failed += 1;
                }
            }
            if analyzed % 128 == 0 && analyzed > 0 {
                println!(
                    "analysed {analyzed} ({:.1}/s), skipped {skipped}, failed {failed}",
                    analyzed as f64 / started.elapsed().as_secs_f64().max(0.001)
                );
                use std::io::Write;
                std::io::stdout().flush().ok();
            }
            if limit.is_some_and(|limit| analyzed >= limit) {
                break 'outer;
            }
        }
        if !progressed {
            break;
        }
    }

    let (stored, pending) = db.media_palette_status()?;
    println!(
        "media palettes: analysed {analyzed}, skipped {skipped}, failed {failed}; stored {stored}, pending {pending} in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

#[cfg(feature = "semantic")]
fn media_status() -> Result<()> {
    let db = open_database()?;
    let (analysed, pending_palettes) = db.media_palette_status()?;
    println!("palettes:   {analysed} analysed, {pending_palettes} pending");
    let (indexed, pending_embeddings) =
        db.media_embedding_status("siglip2-base-patch16-224-int8")?;
    println!("embeddings: {indexed} indexed, {pending_embeddings} pending");
    Ok(())
}
