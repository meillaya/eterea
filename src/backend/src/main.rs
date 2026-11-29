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
    let ids = db.hybrid_search(text, model, &query, 10)?;
    println!(
        "hybrid search: {} hits in {:.1} ms",
        ids.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    let scored: Vec<(String, f32)> = ids
        .into_iter()
        .enumerate()
        .map(|(rank, id)| (id, 1.0 / (rank + 1) as f32))
        .collect();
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
