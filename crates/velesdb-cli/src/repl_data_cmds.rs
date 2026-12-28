//! REPL commands for data operations (bench and export).
//!
//! Covers: `.bench`, `.export`.

use colored::Colorize;
use instant::Instant;
use velesdb_core::{Database, SearchQuality};

use crate::collection_helpers;
use crate::helpers;
use crate::repl_commands::CommandResult;
use crate::session::{format_quality, SessionSettings};

pub(crate) fn cmd_bench(
    db: &Database,
    config: &crate::repl::ReplConfig,
    parts: &[&str],
) -> CommandResult {
    if parts.len() < 2 {
        println!("Usage: .bench <collection_name> [n_queries] [k]\n");
        return CommandResult::Continue;
    }
    let name = parts[1];
    let n_queries: usize = parts
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(100)
        .max(1);
    let k: usize = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(10);

    match db.get_vector_collection(name) {
        Some(col) => {
            let cfg = col.config();
            println!(
                "\nBenchmarking {} ({} points, {}D)...\n",
                name.green(),
                cfg.point_count,
                cfg.dimension
            );
            let (quality, shown) = bench_quality(db, &config.session);
            println!("  {n_queries} queries, k={k}, mode={shown}");

            // Generate random query vectors
            let start = Instant::now();
            let mut total_results = 0usize;

            for i in 0..n_queries {
                // Use deterministic pseudo-random for reproducibility
                let query: Vec<f32> = (0..cfg.dimension)
                    .map(|j| ((i * 31 + j * 17) % 1000) as f32 / 1000.0)
                    .collect();

                // A failed query ends the bench: a throughput over queries
                // that did not run would be a number about nothing.
                let searched = match quality {
                    Some(quality) => col.search_with_quality(&query, k, quality),
                    None => col.search(&query, k),
                };
                match searched {
                    Ok(results) => total_results += results.len(),
                    Err(e) => {
                        return CommandResult::Error(format!(
                            "query {} of {n_queries} failed: {e}",
                            i + 1
                        ));
                    }
                }
            }

            let elapsed = start.elapsed();
            let qps = n_queries as f64 / elapsed.as_secs_f64();
            let avg_latency_ms = elapsed.as_millis() as f64 / n_queries as f64;

            println!("\n{}", "Results:".bold());
            println!("  {} {:.2} queries/sec", "Throughput:".cyan(), qps);
            println!("  {} {:.2} ms", "Avg Latency:".cyan(), avg_latency_ms);
            println!("  {} {} results", "Total Results:".cyan(), total_results);
            println!();
        }
        None => {
            return CommandResult::Error(collection_helpers::missing(db, name, "Collection"));
        }
    }
    CommandResult::Continue
}

/// The quality `.bench` searches at, and the name it prints for it (#2303).
/// A session that set one (`ef_search` over `mode`) gives it, searched with
/// `search_with_quality`. An untouched session gives `None`, searched with
/// `col.search` as a query from that session is, which applies the default
/// `db` was opened with, printed as `(configured default)`.
pub(crate) fn bench_quality(
    db: &Database,
    session: &SessionSettings,
) -> (Option<SearchQuality>, String) {
    let quality = session.search_quality();
    let shown = quality.map_or_else(
        || {
            let configured = db.config().search.resolved_quality();
            format!("{} (configured default)", format_quality(configured))
        },
        format_quality,
    );
    (quality, shown)
}

pub(crate) fn cmd_export(db: &Database, parts: &[&str]) -> CommandResult {
    if parts.len() < 2 {
        println!("Usage: .export <collection_name> [filename.json]\n");
        return CommandResult::Continue;
    }
    let name = parts[1];
    let filename = parts
        .get(2)
        .map_or_else(|| format!("{name}.json"), std::string::ToString::to_string);

    match collection_helpers::resolve_collection(db, name) {
        Some(collection_helpers::TypedCollection::Vector(col)) => {
            let all_ids = col.all_ids();
            let total = all_ids.len();
            println!("Exporting {} records from {}...", total, name.green());

            let records = export_points(&all_ids, |batch| col.get(batch), true);
            match finish_export(&records, &filename) {
                Ok(()) => {}
                Err(msg) => return CommandResult::Error(msg),
            }
        }
        Some(collection_helpers::TypedCollection::Metadata(col)) => {
            let all_ids = col.all_ids();
            let total = all_ids.len();
            println!(
                "Exporting {} records from {} (Metadata)...",
                total,
                name.green()
            );

            let records = export_points(&all_ids, |batch| col.get(batch), false);
            match finish_export(&records, &filename) {
                Ok(()) => {}
                Err(msg) => return CommandResult::Error(msg),
            }
        }
        Some(collection_helpers::TypedCollection::Graph(_)) => {
            return CommandResult::Error(
                "Export is not supported for Graph collections. Use 'velesdb graph get-edges' instead.".to_string()
            );
        }
        None => {
            return CommandResult::Error(collection_helpers::missing(db, name, "Collection"));
        }
    }
    CommandResult::Continue
}

// ============================================================================
// Export helpers
// ============================================================================

/// Exports points in batches, building a JSON record for each.
///
/// `include_vector` controls whether the vector field is included (true for
/// Vector collections, false for Metadata).
fn export_points<F>(all_ids: &[u64], get_batch: F, include_vector: bool) -> Vec<serde_json::Value>
where
    F: Fn(&[u64]) -> Vec<Option<velesdb_core::Point>>,
{
    let batch_size = 1000;
    let mut records = Vec::new();

    for batch in all_ids.chunks(batch_size) {
        let points = get_batch(batch);
        for point in points.into_iter().flatten() {
            let vector = if include_vector {
                Some(point.vector.as_slice())
            } else {
                None
            };
            records.push(helpers::point_to_export_record(
                point.id,
                vector,
                &point.payload,
            ));
        }
    }
    records
}

/// Serializes records and writes them, printing a success message.
fn finish_export(records: &[serde_json::Value], filename: &str) -> Result<(), String> {
    helpers::write_export_file(records, filename)?;
    println!(
        "{} Exported {} records to {}\n",
        "\u{2713}".green(),
        records.len(),
        filename.green()
    );
    Ok(())
}

pub(crate) fn cmd_upsert(db: &Database, parts: &[&str]) -> CommandResult {
    if parts.len() < 4 {
        println!("Usage: .upsert <collection> <id> <vector_json> [payload_json]\n");
        println!(
            "  Example: {} docs 1 [0.1,0.2,0.3,0.4] {{\"title\":\"hello\"}}\n",
            ".upsert".yellow()
        );
        return CommandResult::Continue;
    }
    let name = parts[1];
    let id: u64 = match parts[2].parse() {
        Ok(v) => v,
        Err(_) => return CommandResult::Error(format!("Invalid ID: {}", parts[2])),
    };
    let vector_json = parts[3];

    let vector: Vec<f32> = match serde_json::from_str(vector_json) {
        Ok(v) => v,
        Err(e) => {
            return CommandResult::Error(format!(
                "Invalid vector JSON: {e}\nExpected format: [0.1, 0.2, ...]"
            ));
        }
    };

    // Payload is optional — rejoin remaining parts (may contain spaces in JSON)
    let payload: Option<serde_json::Value> = if parts.len() > 4 {
        let payload_str = parts[4..].join(" ");
        match serde_json::from_str(&payload_str) {
            Ok(v) => Some(v),
            Err(e) => {
                return CommandResult::Error(format!(
                    "Invalid payload JSON: {e}\nExpected format: {{\"key\": \"value\"}}"
                ));
            }
        }
    } else {
        None
    };

    match db.get_vector_collection(name) {
        Some(col) => {
            let expected_dim = col.config().dimension;
            if vector.len() != expected_dim {
                return CommandResult::Error(format!(
                    "Dimension mismatch: collection '{}' expects {} dimensions, got {}",
                    name,
                    expected_dim,
                    vector.len()
                ));
            }
            let point = velesdb_core::Point::new(id, vector, payload);
            match col.upsert(vec![point]) {
                Ok(()) => {
                    if let Err(e) = col.flush() {
                        return CommandResult::Error(format!(
                            "Upsert succeeded but flush failed: {e}"
                        ));
                    }
                    println!(
                        "{} Upserted point {} into '{}'\n",
                        "\u{2713}".green(),
                        id.to_string().cyan(),
                        name.green()
                    );
                }
                Err(e) => return CommandResult::Error(format!("Upsert error: {e}")),
            }
        }
        None => {
            return CommandResult::Error(collection_helpers::missing(
                db,
                name,
                "Vector collection",
            ));
        }
    }
    CommandResult::Continue
}

#[cfg(test)]
#[path = "repl_data_cmds_tests.rs"]
mod repl_data_cmds_tests;
