//! Handlers for data commands: `export`, `import`, `get`, `upsert`, `delete-points`, `stream-insert`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use colored::Colorize;

use crate::cli_types::MetricArg;
use crate::cli_types::StorageModeArg;
use crate::import;

/// Handles the `export` subcommand: exports a vector collection to
/// JSON / JSONL / CSV, optionally filtered by a `--where` VelesQL condition.
pub fn handle_export(
    path: &Path,
    collection: &str,
    output: Option<PathBuf>,
    format: Option<crate::cli_types::ExportFormatArg>,
    where_clause: Option<String>,
    include_vectors: bool,
) -> Result<()> {
    let db = crate::helpers::open_database(path)?;
    let col = db.get_vector_collection(collection).ok_or_else(|| {
        anyhow::anyhow!(
            "Vector collection '{}' not found. Export requires a vector collection.",
            collection
        )
    })?;

    let format = format.unwrap_or_else(|| infer_export_format(output.as_deref()));
    let output_path =
        output.unwrap_or_else(|| PathBuf::from(format!("{collection}.{}", format.extension())));
    let filter = where_clause
        .as_deref()
        .map(crate::export::parse_where_filter)
        .transpose()?;

    crate::info!("Exporting records from {}...", collection.green());

    let count = crate::export::export_collection(
        &col,
        &output_path,
        format,
        include_vectors,
        filter.as_ref(),
        crate::export::page_size(&db.config().search),
    )?;
    crate::info!(
        "{} Exported {} records to {}",
        "\u{2713}".green(),
        count,
        output_path.display().to_string().green()
    );
    Ok(())
}

/// Infers the export format from the `--output` file extension.
///
/// `.jsonl`/`.ndjson` → JSONL, `.csv` → CSV, anything else → JSON
/// (a missing or exotic extension must not surprise: JSON is the format
/// exports have always produced).
fn infer_export_format(output: Option<&Path>) -> crate::cli_types::ExportFormatArg {
    use crate::cli_types::ExportFormatArg;

    match output
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("jsonl" | "ndjson") => ExportFormatArg::Jsonl,
        Some("csv") => ExportFormatArg::Csv,
        _ => ExportFormatArg::Json,
    }
}

/// Handles the `import` subcommand: imports data from CSV, JSONL or VRB1.
#[allow(clippy::too_many_arguments)] // Reason: mirrors clap subcommand field count directly
pub fn handle_import(
    file: &Path,
    database: &Path,
    collection: String,
    dimension: Option<usize>,
    metric: Option<MetricArg>,
    storage_mode: StorageModeArg,
    id_column: String,
    vector_column: String,
    batch_size: usize,
    progress: bool,
    dry_run: bool,
    on_conflict: crate::cli_types::OnConflictArg,
    continue_on_error: bool,
    error_report: Option<PathBuf>,
) -> Result<()> {
    use crate::cli_types::OnConflictArg;

    let db = crate::helpers::open_database(database)?;
    let config = import::ImportConfig {
        collection,
        dimension,
        metric: metric.map(Into::into),
        storage_mode: storage_mode.into(),
        batch_size,
        id_column,
        vector_column,
        show_progress: progress && !dry_run,
        dry_run,
        on_conflict: match on_conflict {
            OnConflictArg::Upsert => import::OnConflict::Upsert,
            OnConflictArg::Skip => import::OnConflict::Skip,
            OnConflictArg::Fail => import::OnConflict::Fail,
        },
        continue_on_error,
        error_report,
    };

    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");

    let stats = match ext.to_lowercase().as_str() {
        "jsonl" | "ndjson" => import::import_jsonl(&db, file, &config)?,
        "csv" => import::import_csv(&db, file, &config)?,
        "bin" | "vrb1" => import::import_raw_bulk(&db, file, &config)?,
        _ => {
            anyhow::bail!(
                "Unsupported file format: {}. Use .csv, .jsonl, or .bin (VRB1)",
                ext
            );
        }
    };

    print_import_summary(&stats, dry_run, config.error_report.is_some());
    Ok(())
}

/// Prints the import (or dry-run) summary, including conflict and error
/// detail introduced by `--on-conflict`, `--dry-run` and `--error-report`.
fn print_import_summary(stats: &import::ImportStats, dry_run: bool, report_written: bool) {
    crate::info!(
        "\n{}",
        if dry_run {
            "Import Dry-Run Summary".cyan().bold()
        } else {
            "Import Summary".green().bold()
        }
    );
    crate::info!("  Total records:    {}", stats.total);
    crate::info!(
        "  {}:         {}",
        if dry_run { "Would import" } else { "Imported" },
        stats.imported.to_string().green()
    );
    if stats.conflicts > 0 {
        crate::info!(
            "  Conflicts:        {}",
            stats.conflicts.to_string().yellow()
        );
    }
    if stats.skipped > 0 {
        crate::info!("  Skipped:          {}", stats.skipped.to_string().yellow());
    }
    if stats.errors > 0 {
        crate::info!("  Errors:           {}", stats.errors.to_string().red());
        print_error_details(stats, report_written);
    }
    crate::info!("  Duration:         {} ms", stats.duration_ms);
    crate::info!(
        "  Throughput:       {:.0} records/sec",
        stats.records_per_sec()
    );
}

/// Prints the first rejected records and where the full list lives.
fn print_error_details(stats: &import::ImportStats, report_written: bool) {
    const SHOWN: usize = 10;
    for e in stats.error_details.iter().take(SHOWN) {
        crate::info!("    record {}: {}", e.line, e.reason);
    }
    if stats.errors > stats.error_details.len() {
        crate::info!(
            "    … and {} more",
            stats.errors - stats.error_details.len()
        );
    }
    if report_written {
        crate::info!("  Full list written to --error-report file");
    }
}

/// Handles the `get` subcommand: retrieves a single point by ID.
pub fn handle_get(path: &Path, collection: &str, id: u64, format: &str) -> Result<()> {
    let db = crate::helpers::open_database(path)?;
    let col = db.get_vector_collection(collection).ok_or_else(|| {
        anyhow::Error::new(velesdb_core::Error::CollectionNotFound(
            collection.to_string(),
        ))
    })?;

    let points = col.get(&[id]);

    if crate::output::is_machine(format) {
        print_point_json(points, format)?;
    } else {
        print_point_table(points, id);
    }
    Ok(())
}

/// Prints a point as a machine format (json, jsonl, csv).
fn print_point_json(points: Vec<Option<velesdb_core::Point>>, format: &str) -> Result<()> {
    let output = points
        .into_iter()
        .flatten()
        .next()
        .map_or(serde_json::Value::Null, |point| {
            serde_json::json!({
                "id": point.id,
                "vector": point.vector,
                "payload": point.payload
            })
        });
    crate::output::print_machine(&output, format)
}

/// Prints a point as a colored table.
fn print_point_table(points: Vec<Option<velesdb_core::Point>>, id: u64) {
    if let Some(point) = points.into_iter().flatten().next() {
        println!("\n{}", "Point Found".bold().underline());
        println!("  ID: {}", point.id.to_string().green());
        println!("  Vector: [{} dimensions]", point.vector.len());
        if let Some(payload) = &point.payload {
            println!("  Payload: {payload}");
        }
    } else {
        println!("{} Point with ID {} not found", "\u{274c}".red(), id);
    }
}

/// Handles the `upsert` subcommand: inserts or updates a single point.
pub fn handle_upsert(
    path: &Path,
    collection: &str,
    id: u64,
    vector: Option<String>,
    payload: Option<String>,
) -> Result<()> {
    let db = crate::helpers::open_database(path)?;
    let col = db.get_vector_collection(collection).ok_or_else(|| {
        anyhow::Error::new(velesdb_core::Error::CollectionNotFound(
            collection.to_string(),
        ))
    })?;

    let vec_data = parse_vector_json(vector)?;
    let payload_data = parse_payload_json(payload)?;

    let point = velesdb_core::Point::new(id, vec_data, payload_data);
    col.upsert(vec![point])
        .map_err(|e| anyhow::anyhow!("Upsert failed: {e}"))?;

    crate::info!(
        "{} Upserted point {} into '{}'",
        "\u{2705}".green(),
        id.to_string().green(),
        collection.cyan()
    );
    Ok(())
}

/// Parses an optional vector JSON string into a `Vec<f32>`.
fn parse_vector_json(raw: Option<String>) -> Result<Vec<f32>> {
    match raw {
        Some(v) => {
            serde_json::from_str(&v).map_err(|e| anyhow::anyhow!("Invalid vector JSON: {e}"))
        }
        None => Ok(vec![]),
    }
}

/// Parses an optional payload JSON string into a `serde_json::Value`.
fn parse_payload_json(raw: Option<String>) -> Result<Option<serde_json::Value>> {
    match raw {
        Some(p) => {
            let v = serde_json::from_str(&p)
                .map_err(|e| anyhow::anyhow!("Invalid payload JSON: {e}"))?;
            Ok(Some(v))
        }
        None => Ok(None),
    }
}

/// Handles the `delete-points` subcommand: removes points by ID.
pub fn handle_delete_points(path: &Path, collection: &str, ids: &[u64]) -> Result<()> {
    let db = crate::helpers::open_database(path)?;
    let col = db.get_vector_collection(collection).ok_or_else(|| {
        anyhow::Error::new(velesdb_core::Error::CollectionNotFound(
            collection.to_string(),
        ))
    })?;

    col.delete(ids)
        .map_err(|e| anyhow::anyhow!("Delete failed: {e}"))?;

    crate::info!(
        "{} Deleted {} point(s) from '{}'",
        "\u{2705}".green(),
        ids.len(),
        collection.cyan()
    );
    Ok(())
}

/// Handles the `scroll` subcommand: cursor-based pagination through a collection.
pub fn handle_scroll(
    path: &Path,
    collection: &str,
    batch_size: Option<usize>,
    cursor: Option<u64>,
    format: &str,
) -> Result<()> {
    let db = crate::helpers::open_database(path)?;
    let col = db.get_vector_collection(collection).ok_or_else(|| {
        anyhow::Error::new(velesdb_core::Error::CollectionNotFound(
            collection.to_string(),
        ))
    })?;

    let batch = col
        .scroll_batch(cursor, crate::helpers::scroll_page(&db, batch_size), None)
        .map_err(|e| anyhow::anyhow!("Scroll failed: {e}"))?;

    if crate::output::is_machine(format) {
        print_scroll_json(&batch, format)
    } else {
        print_scroll_table(&batch, collection);
        Ok(())
    }
}

/// Prints scroll results as a machine format (suitable for piping).
fn print_scroll_json(batch: &velesdb_core::ScrollBatch, format: &str) -> Result<()> {
    let output = serde_json::json!({
        "points": batch.points.iter().map(|p| {
            serde_json::json!({
                "id": p.id,
                "vector": p.vector,
                "payload": p.payload
            })
        }).collect::<Vec<_>>(),
        "nextCursor": batch.next_cursor
    });
    crate::output::print_machine(&output, format)
}

/// Prints scroll results as a colored table.
fn print_scroll_table(batch: &velesdb_core::ScrollBatch, collection: &str) {
    println!(
        "\n{} ({} points)",
        format!("Scroll: {collection}").bold().underline(),
        batch.points.len()
    );
    for p in &batch.points {
        println!(
            "  ID: {} [{} dims]",
            p.id.to_string().green(),
            p.vector.len()
        );
        if let Some(payload) = &p.payload {
            println!("    Payload: {payload}");
        }
    }
    if let Some(next) = batch.next_cursor {
        println!(
            "\n  Next cursor: {} (pass --cursor {} to continue)",
            next.to_string().cyan(),
            next
        );
    } else {
        println!("\n  {} End of collection", "\u{2713}".green());
    }
}

/// Handles the `stream-insert` subcommand: reads JSONL from stdin and upserts in micro-batches.
///
/// Each line must be a JSON object with `id` (number), `vector` (array of numbers),
/// and optional `payload` (object). Example:
/// ```json
/// {"id": 1, "vector": [0.1, 0.2, 0.3], "payload": {"title": "Doc 1"}}
/// ```
pub fn handle_stream_insert(path: &Path, collection: &str, batch_size: usize) -> Result<()> {
    use std::io::BufRead;

    let db = crate::helpers::open_database(path)?;
    let col = db.get_vector_collection(collection).ok_or_else(|| {
        anyhow::Error::new(velesdb_core::Error::CollectionNotFound(
            collection.to_string(),
        ))
    })?;

    let stdin = std::io::stdin();
    let reader = stdin.lock();

    let mut batch: Vec<velesdb_core::Point> = Vec::with_capacity(batch_size);
    let mut total_inserted: usize = 0;
    let mut total_errors: usize = 0;

    for line_result in reader.lines() {
        let line = line_result?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match parse_point_json(trimmed) {
            Ok(point) => {
                batch.push(point);
                if batch.len() >= batch_size {
                    let count = batch.len();
                    flush_batch(&col, &mut batch)?;
                    total_inserted += count;
                    eprint!("\r  Inserted: {total_inserted}");
                }
            }
            Err(e) => {
                total_errors += 1;
                eprintln!("\r  Skipping invalid line: {e}");
            }
        }
    }

    // Flush remaining batch
    if !batch.is_empty() {
        let count = batch.len();
        flush_batch(&col, &mut batch)?;
        total_inserted += count;
    }

    eprintln!();
    println!(
        "{} Stream insert complete: {} inserted, {} errors",
        "\u{2705}".green(),
        total_inserted.to_string().green(),
        format_error_count(total_errors),
    );
    Ok(())
}

/// Upserts a batch of points and drains the buffer via `std::mem::take`.
fn flush_batch(
    col: &velesdb_core::VectorCollection,
    batch: &mut Vec<velesdb_core::Point>,
) -> Result<()> {
    col.upsert(std::mem::take(batch))
        .map_err(|e| anyhow::anyhow!("Upsert failed: {e}"))
}

/// Formats the error count: red if non-zero, plain "0" otherwise.
fn format_error_count(count: usize) -> String {
    if count > 0 {
        count.to_string().red().to_string()
    } else {
        "0".to_string()
    }
}

/// Parses a single JSONL line into a [`velesdb_core::Point`].
///
/// Expected format: `{"id": <u64>, "vector": [<f32>, ...], "payload": {...}}`
fn parse_point_json(json_str: &str) -> Result<velesdb_core::Point> {
    let v: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| anyhow::anyhow!("JSON parse error: {e}"))?;

    let id = v
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| anyhow::anyhow!("Missing or invalid 'id' field"))?;

    let vector = parse_vector_array(&v)?;
    let payload = v.get("payload").cloned();

    Ok(velesdb_core::Point::new(id, vector, payload))
}

/// Extracts the `"vector"` field from a JSON value as `Vec<f32>`.
fn parse_vector_array(v: &serde_json::Value) -> Result<Vec<f32>> {
    let arr = v
        .get("vector")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("Missing or invalid 'vector' field"))?;

    arr.iter()
        .map(|n| {
            n.as_f64()
                .map(|f| f as f32)
                .ok_or_else(|| anyhow::anyhow!("Non-numeric value in vector"))
        })
        .collect()
}
