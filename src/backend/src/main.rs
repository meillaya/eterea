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
        "tags-bridge" => {
            tags_bridge(args[2..].iter().cloned())?;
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
        "media-vault" => {
            media_vault(args[2..].iter().cloned())?;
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
        #[cfg(feature = "semantic")]
        "media-embed" => {
            media_embed(args[2..].iter().cloned())?;
        }
        #[cfg(feature = "semantic")]
        "image-search" => {
            image_search(args[2..].iter().cloned())?;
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
    println!("  eterea-cli tags-bridge [--dry-run]");
    println!("                                 - Turn body hashtags into tags");
    println!("  eterea-cli embedding-status [model]");
    println!("                                 - Show indexed and pending vectors");
    println!("  eterea-cli embedding-import <model> <vectors.jsonl>");
    println!("                                 - Load precomputed vectors (dev tooling)");
    println!("  eterea-cli embedding-search <model> <query-vector.json>");
    println!("                                 - Rank by vector similarity only");
    println!("  eterea-cli hybrid-search <model> <query-vector.json> <text...>");
    println!("                                 - Fuse vector and keyword rankings (RRF)");
    println!("  eterea-cli media-vault [--fetch] [--adopt-cache] [--verify]");
    println!("      [--dry-run] [--limit N]");
    println!(
        "                                 - Durable offline image store: status, fill, verify"
    );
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
        println!("  eterea-cli media-embed [--fetch] [--limit N] [--batch N] [--model-dir DIR]");
        println!("      - Fill the image-embedding queue with SigLIP 2");
        println!("  eterea-cli image-search [--limit N] [--model-dir DIR] <text...>");
        println!("      - Rank the archive's images against a text query");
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

/// Turn hashtags mentioned in post bodies into tags, archive-wide.
///
/// The import path already does this for new posts; the pass is for archives
/// that predate it, and it is idempotent. `--dry-run` reports the plan.
fn tags_bridge(args: impl Iterator<Item = String>) -> Result<()> {
    let mut dry_run = false;
    for argument in args {
        match argument.as_str() {
            "--dry-run" => dry_run = true,
            other => anyhow::bail!("unknown tags-bridge argument {other}"),
        }
    }
    let db = open_database()?;
    let plan = db.hashtag_bridge_plan()?;
    let missing: usize = plan.iter().map(|item| item.missing.len()).sum();
    println!(
        "hashtag bridge: {} post{} would gain {} tag{}",
        plan.len(),
        if plan.len() == 1 { "" } else { "s" },
        missing,
        if missing == 1 { "" } else { "s" }
    );
    for item in plan.iter().take(10) {
        println!("  {}  {}", item.bookmark_id, item.missing.join(" "));
    }
    if plan.len() > 10 {
        println!("  ... and {} more", plan.len() - 10);
    }
    if dry_run {
        return Ok(());
    }
    let report = db.apply_hashtag_bridge()?;
    println!(
        "bridged: {} post{}, {} new tag{}, {} new links",
        report.posts,
        if report.posts == 1 { "" } else { "s" },
        report.tags_added,
        if report.tags_added == 1 { "" } else { "s" },
        report.links_added
    );
    Ok(())
}

/// Human-readable byte count for CLI summaries.
fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.1} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// The durable offline image vault: status, fill, adoption and verification.
///
/// The app writes every image it fetches into the vault; this command covers
/// the archive-wide preload (so a fresh install can go offline in one pass),
/// moving an existing bounded cache into the vault, and an integrity check.
fn media_vault(mut args: impl Iterator<Item = String>) -> Result<()> {
    use eterea_media::{
        CacheKey, DiskCache, DiskCacheConfig, ImageKind, IndexFetcher, MediaVault,
        MAX_INDEX_IMAGE_BYTES,
    };

    let mut fetch = false;
    let mut adopt = false;
    let mut verify = false;
    let mut dry_run = false;
    let mut limit: Option<usize> = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--fetch" => fetch = true,
            "--adopt-cache" => adopt = true,
            "--verify" => verify = true,
            "--dry-run" => dry_run = true,
            "--limit" => {
                limit = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--limit needs a number"))?
                        .parse()?,
                )
            }
            other => anyhow::bail!("unknown media-vault argument {other}"),
        }
    }

    let dir = eterea_core::media_vault_dir();
    let cache_dir = eterea_core::media_cache_dir();

    if adopt {
        let cache = DiskCache::open(DiskCacheConfig::new(&cache_dir))
            .map_err(|error| anyhow!("failed to open the media cache: {error}"))?;
        let vault = MediaVault::open(&dir)
            .map_err(|error| anyhow!("failed to open the vault at {}: {error}", dir.display()))?;
        let started = std::time::Instant::now();
        let stats = vault.adopt(&cache);
        println!(
            "adopted {} images ({} payload) into the vault in {:.2}s; skipped {}",
            stats.adopted,
            format_bytes(stats.bytes),
            started.elapsed().as_secs_f64(),
            stats.skipped
        );
        println!(
            "cache: {} images, {} left",
            cache.entry_count(),
            format_bytes(cache.byte_len())
        );
        return Ok(());
    }

    if verify {
        let vault = MediaVault::open(&dir)
            .map_err(|error| anyhow!("failed to open the vault at {}: {error}", dir.display()))?;
        let started = std::time::Instant::now();
        let report = vault.verify();
        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        println!(
            "verified {} images, {} corrupt, {} read ({:.1} MiB/s) in {:.2}s",
            report.verified,
            report.corrupted,
            format_bytes(report.bytes),
            report.bytes as f64 / (1024.0 * 1024.0) / elapsed,
            elapsed
        );
        return Ok(());
    }

    let vault = MediaVault::open(&dir)
        .map_err(|error| anyhow!("failed to open the vault at {}: {error}", dir.display()))?;

    if !fetch {
        let stats = vault.stats();
        println!(
            "offline vault: {} images, {} at {}",
            stats.entries,
            format_bytes(stats.bytes),
            dir.display()
        );
        if let Ok(cache) = DiskCache::open(DiskCacheConfig::new(&cache_dir)) {
            if cache.entry_count() > 0 {
                println!(
                    "bounded cache: {} images, {} at {} (run --adopt-cache to move them)",
                    cache.entry_count(),
                    format_bytes(cache.byte_len()),
                    cache_dir.display()
                );
            }
        }
        return Ok(());
    }

    let db = open_database()?;
    let targets = db.media_vault_targets()?;
    let mut missing: Vec<(ImageKind, String)> = Vec::new();
    let mut already = 0usize;
    for target in targets {
        let kind = match target.kind {
            eterea_core::VaultTargetKind::Image => ImageKind::Image,
            eterea_core::VaultTargetKind::Poster => ImageKind::Poster,
            eterea_core::VaultTargetKind::Avatar => ImageKind::Avatar,
        };
        let key = CacheKey::for_request(kind, &target.url);
        if vault.get(&key).is_some() {
            already += 1;
            continue;
        }
        if limit.is_some_and(|limit| missing.len() >= limit) {
            break;
        }
        missing.push((kind, target.url));
    }
    if dry_run {
        println!(
            "vault plan: {} to fetch, {} already stored",
            missing.len(),
            already
        );
        return Ok(());
    }
    if missing.is_empty() {
        println!("offline vault is complete: {already} images already stored");
        return Ok(());
    }

    // Fetching is CDN-latency bound like the image index pass; a handful of
    // workers with warm connections is the measured optimum (see
    // docs/design/offline-media.md). Bytes are stored on this thread so the
    // vault's counters stay exact and disk writes never race.
    const WORKERS: usize = 8;
    let started = std::time::Instant::now();
    let mut stored = 0usize;
    let mut failed = 0usize;
    let mut stored_bytes = 0u64;
    let mut failed_examples: Vec<String> = Vec::new();

    let (job_tx, job_rx) = std::sync::mpsc::channel::<(usize, String)>();
    let (done_tx, done_rx) =
        std::sync::mpsc::channel::<(usize, Result<Vec<u8>, eterea_media::MediaError>)>();
    let job_rx = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
    let mut handles = Vec::with_capacity(WORKERS);
    for _ in 0..WORKERS.min(missing.len()) {
        let job_rx = std::sync::Arc::clone(&job_rx);
        let done_tx = done_tx.clone();
        handles.push(std::thread::spawn(move || {
            let fetcher = IndexFetcher::new();
            loop {
                let job = {
                    let receiver = job_rx.lock().expect("vault fetch queue lock");
                    receiver.recv()
                };
                let Ok((index, url)) = job else {
                    break;
                };
                let result = fetcher.fetch(&url, MAX_INDEX_IMAGE_BYTES);
                if done_tx.send((index, result)).is_err() {
                    break;
                }
            }
        }));
    }
    drop(done_tx);
    for (index, (_, url)) in missing.iter().enumerate() {
        if job_tx.send((index, url.clone())).is_err() {
            break;
        }
    }
    drop(job_tx);

    for _ in 0..missing.len() {
        let Ok((index, result)) = done_rx.recv() else {
            break;
        };
        let (kind, url) = &missing[index];
        match result {
            Ok(bytes) if !bytes.is_empty() => {
                let key = CacheKey::for_request(*kind, url);
                if vault.insert(&key, &bytes) {
                    stored += 1;
                    stored_bytes = stored_bytes.saturating_add(bytes.len() as u64);
                } else {
                    failed += 1;
                }
            }
            _ => {
                failed += 1;
                if failed_examples.len() < 5 {
                    failed_examples.push(url.clone());
                }
            }
        }
        if (stored + failed).is_multiple_of(64) {
            println!(
                "vaulted {stored} ({:.1}/s), skipped {already}, failed {failed}",
                stored as f64 / started.elapsed().as_secs_f64().max(0.001)
            );
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    let stats = vault.stats();
    println!(
        "vault fetch: stored {stored} ({}), failed {failed}, skipped {already} in {:.1}s; vault now {} images, {}",
        format_bytes(stored_bytes),
        started.elapsed().as_secs_f64(),
        stats.entries,
        format_bytes(stats.bytes)
    );
    if !failed_examples.is_empty() {
        println!("failed examples:");
        for url in &failed_examples {
            println!("  {url}");
        }
    }
    Ok(())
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
    let mut batch = 1usize;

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
    let cache = eterea_media::DiskCache::open(eterea_media::DiskCacheConfig::new(
        eterea_core::media_cache_dir(),
    ))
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
            if analyzed > 0 && analyzed.is_multiple_of(128) {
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

/// Where the SigLIP ONNX export lives: `ETEREA_SIGLIP_DIR` for a working
/// copy, the cache directory the app uses otherwise.
#[cfg(feature = "semantic")]
fn siglip_model_dir() -> PathBuf {
    std::env::var_os("ETEREA_SIGLIP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(eterea_core::siglip_model::default_model_dir)
}

/// Fill the image-embedding queue with SigLIP 2 vision vectors.
///
/// Without `--fetch` only bytes already in the media cache are embedded;
/// `--fetch` downloads the small rendition of each image, which is what a
/// first pass on a fresh archive needs.
#[cfg(feature = "semantic")]
fn media_embed(mut args: impl Iterator<Item = String>) -> Result<()> {
    use eterea_core::siglip_model::{SiglipVision, SIGLIP_IMAGE_SIDE, SIGLIP_MODEL_NAME};

    let mut fetch = false;
    let mut limit: Option<usize> = None;
    let mut batch = 1usize;
    let mut model_dir = siglip_model_dir();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--fetch" => fetch = true,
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
                    .parse::<usize>()
                    .map_err(|_| anyhow!("--batch needs a number"))?
                    .clamp(1, 32)
            }
            "--model-dir" => {
                model_dir = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow!("--model-dir needs a path"))?
            }
            other => anyhow::bail!("unknown media-embed argument {other}"),
        }
    }

    let vision_path = model_dir.join("vision_model_int8.onnx");
    if !vision_path.exists() {
        anyhow::bail!(
            "SigLIP vision model not found at {} (set ETEREA_SIGLIP_DIR or pass --model-dir)",
            vision_path.display()
        );
    }
    let vision = SiglipVision::load(&vision_path)?;
    let db = open_database()?;
    let cache = eterea_media::DiskCache::open(eterea_media::DiskCacheConfig::new(
        eterea_core::media_cache_dir(),
    ))
    .map_err(|error| anyhow!("failed to open the media cache: {error}"))?;

    let started = std::time::Instant::now();
    let mut embedded = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut fetch_failed = 0usize;
    let mut decode_failed = 0usize;
    let mut fetch_seconds = 0.0f64;
    let mut decode_seconds = 0.0f64;
    let mut infer_seconds = 0.0f64;

    // Fetching is CDN-latency bound, so a few workers each keep a connection
    // warm; decode and inference stay on this thread (one ONNX session, one
    // SQLite connection).
    const WORKERS: usize = 8;
    let workers = WORKERS.min(limit.unwrap_or(WORKERS).max(1));
    let (job_tx, job_rx) = std::sync::mpsc::channel::<(usize, String, String)>();
    let (done_tx, done_rx) =
        std::sync::mpsc::channel::<(usize, Result<Vec<u8>, eterea_media::MediaError>, f64)>();
    let job_rx = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let job_rx = std::sync::Arc::clone(&job_rx);
        let done_tx = done_tx.clone();
        handles.push(std::thread::spawn(move || {
            let fetcher = eterea_media::IndexFetcher::new();
            loop {
                let job = {
                    let receiver = job_rx.lock().expect("fetch job queue lock");
                    receiver.recv()
                };
                let Ok((index, small, original)) = job else {
                    break;
                };
                let started = std::time::Instant::now();
                // The small rendition is what a pass wants, but a few media
                // only serve the original; one fallback keeps them indexed.
                let bytes = fetcher
                    .fetch(&small, eterea_media::MAX_INDEX_IMAGE_BYTES)
                    .or_else(|_| fetcher.fetch(&original, eterea_media::MAX_INDEX_IMAGE_BYTES));
                let elapsed = started.elapsed().as_secs_f64();
                if done_tx.send((index, bytes, elapsed)).is_err() {
                    break;
                }
            }
        }));
    }
    drop(done_tx);

    let window = workers * 4;
    'outer: loop {
        let pending = db.pending_media_embeddings(window)?;
        if pending.is_empty() {
            break;
        }
        let mut ready: Vec<(eterea_core::PendingMedia, Vec<f32>)> =
            Vec::with_capacity(pending.len());
        let mut dropped: Vec<i64> = Vec::new();
        let mut jobs: Vec<Option<eterea_core::PendingMedia>> = Vec::new();
        for row in pending {
            let Some((url, kind)) = media_display_url(&row) else {
                dropped.push(row.media_id);
                failed += 1;
                continue;
            };
            // SigLIP reduces every image to 224 px, so the small rendition is
            // enough and costs a quarter of the bytes.
            let original = url.to_string();
            let url = eterea_logic::gallery::small_media_url(url);
            let key = eterea_media::CacheKey::for_request(kind, &url);
            match cache.get(&key) {
                Some(bytes) => {
                    let started = std::time::Instant::now();
                    match eterea_media::decode_rgb_center_square(&bytes, SIGLIP_IMAGE_SIDE) {
                        Ok(pixels) => ready.push((row, pixels)),
                        Err(_) => {
                            dropped.push(row.media_id);
                            failed += 1;
                            decode_failed += 1;
                        }
                    }
                    decode_seconds += started.elapsed().as_secs_f64();
                }
                None if fetch => {
                    if job_tx.send((jobs.len(), url, original)).is_err() {
                        break 'outer;
                    }
                    jobs.push(Some(row));
                }
                None => skipped += 1,
            }
        }
        for _ in 0..jobs.len() {
            let (index, result, elapsed) = done_rx
                .recv()
                .map_err(|_| anyhow!("image fetch workers stopped"))?;
            fetch_seconds += elapsed;
            let row = jobs[index].take().expect("one result per job");
            match result {
                Ok(bytes) => {
                    let started = std::time::Instant::now();
                    let decoded = eterea_media::decode_rgb_center_square(&bytes, SIGLIP_IMAGE_SIDE);
                    decode_seconds += started.elapsed().as_secs_f64();
                    match decoded {
                        Ok(pixels) => ready.push((row, pixels)),
                        Err(_) => {
                            dropped.push(row.media_id);
                            failed += 1;
                            decode_failed += 1;
                        }
                    }
                }
                Err(_) => {
                    dropped.push(row.media_id);
                    failed += 1;
                    fetch_failed += 1;
                }
            }
        }
        for media_id in dropped {
            db.drop_pending_media("media_embedding_queue", media_id)?;
        }
        if ready.is_empty() {
            continue;
        }
        for chunk in ready.chunks(batch) {
            let pixels: Vec<Vec<f32>> = chunk.iter().map(|(_, pixels)| pixels.clone()).collect();
            let started_infer = std::time::Instant::now();
            let vectors = vision.embed_images(&pixels)?;
            infer_seconds += started_infer.elapsed().as_secs_f64();
            for ((row, _), vector) in chunk.iter().zip(vectors.iter()) {
                db.store_media_embedding(row.media_id, SIGLIP_MODEL_NAME, vector)?;
                embedded += 1;
            }
        }
        if embedded % 64 < ready.len() {
            println!(
                "embedded {embedded} ({:.1}/s), skipped {skipped}, failed {failed}",
                embedded as f64 / started.elapsed().as_secs_f64().max(0.001)
            );
            use std::io::Write;
            std::io::stdout().flush().ok();
        }
        if limit.is_some_and(|limit| embedded >= limit) {
            break 'outer;
        }
        if !fetch && skipped > 0 {
            break;
        }
    }
    drop(job_tx);
    for handle in handles {
        let _ = handle.join();
    }

    let (stored, pending) = db.media_embedding_status(SIGLIP_MODEL_NAME)?;
    println!(
        "media embeddings: embedded {embedded}, skipped {skipped}, failed {failed} ({fetch_failed} fetch, {decode_failed} decode); stored {stored}, pending {pending} in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    println!(
        "  time: fetch {fetch_seconds:.1}s, decode {decode_seconds:.1}s, inference {infer_seconds:.1}s"
    );
    Ok(())
}

/// Rank the archive's images against a text query with the SigLIP text tower.
#[cfg(feature = "semantic")]
fn image_search(mut args: impl Iterator<Item = String>) -> Result<()> {
    use eterea_core::siglip_model::{SiglipText, SIGLIP_MODEL_NAME};

    let mut limit = 10usize;
    let mut model_dir = siglip_model_dir();
    let mut text: Vec<String> = Vec::new();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--limit" => {
                limit = args
                    .next()
                    .ok_or_else(|| anyhow!("--limit needs a number"))?
                    .parse()
                    .map_err(|_| anyhow!("--limit needs a number"))?
            }
            "--model-dir" => {
                model_dir = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow!("--model-dir needs a path"))?
            }
            _ => text.push(argument),
        }
    }
    let text = text.join(" ");
    if text.trim().is_empty() {
        anyhow::bail!("image-search needs a text query");
    }
    let text_model = model_dir.join("text_model_int8.onnx");
    let tokenizer = model_dir.join("tokenizer.json");
    if !text_model.exists() || !tokenizer.exists() {
        anyhow::bail!(
            "SigLIP text model not found in {} (set ETEREA_SIGLIP_DIR or pass --model-dir)",
            model_dir.display()
        );
    }
    let db = open_database()?;
    let query = SiglipText::load(&text_model, &tokenizer)?.embed_query(text.trim())?;
    let rows = db.load_media_embeddings(SIGLIP_MODEL_NAME)?;
    if rows.is_empty() {
        anyhow::bail!("no image embeddings stored; run `eterea-cli media-embed --fetch` first");
    }
    let dim = rows[0].vector.len();
    let mut media = Vec::with_capacity(rows.len());
    let mut bookmarks = Vec::with_capacity(rows.len());
    let mut data = Vec::with_capacity(rows.len() * dim);
    for row in &rows {
        if row.vector.len() != dim {
            continue;
        }
        media.push(row.media_id);
        bookmarks.push(row.bookmark_id.clone());
        data.extend_from_slice(&row.vector);
    }

    let mut seen = std::collections::HashSet::new();
    let mut chosen: Vec<(i64, f32)> = Vec::new();
    for (index, score) in eterea_logic::semantic::rank_rows(&data, dim, &query, limit * 4) {
        if seen.insert(bookmarks[index].as_str()) {
            chosen.push((media[index], score));
            if chosen.len() >= limit {
                break;
            }
        }
    }
    let hits = db.media_hits(&chosen.iter().map(|(id, _)| *id).collect::<Vec<_>>())?;
    println!(
        "image matches for {:?} ({} vectors, {} posts)",
        text.trim(),
        rows.len(),
        chosen.len()
    );
    for (rank, ((media_id, score), hit)) in chosen.iter().zip(hits.iter()).enumerate() {
        let alt = hit.alt_text.as_deref().unwrap_or("");
        let snippet: String = hit.content.chars().take(60).collect();
        println!(
            "{:>3}. {score:.3}  @{:<20} {:<6} {:<28} {}",
            rank + 1,
            hit.handle,
            hit.media_type,
            truncate_ellipsis(alt, 26),
            truncate_ellipsis(&snippet, 60)
        );
        println!("      media {media_id}  {}", hit.url);
    }
    Ok(())
}

#[cfg(feature = "semantic")]
fn truncate_ellipsis(text: &str, width: usize) -> String {
    let mut out: String = text.chars().take(width).collect();
    if text.chars().count() > width {
        out.push('…');
    }
    out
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
