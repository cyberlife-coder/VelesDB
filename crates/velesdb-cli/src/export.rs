//! Streaming export for `data export`.
//!
//! Pages the collection through `scroll_batch` (bounded memory at any
//! collection size) and writes JSON, JSONL or CSV. `--where` accepts a VelesQL
//! filter condition lowered through [`Filter::try_from_where`], which fails
//! closed on anything a row-level predicate cannot express.

use std::collections::BTreeSet;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result};
use velesdb_core::config::SearchConfig;
use velesdb_core::velesql::Parser;
use velesdb_core::{Filter, Point, VectorCollection};

use crate::cli_types::ExportFormatArg;
use crate::helpers;

const PAGE_SIZE: usize = 1000;

/// The page `data export` scrolls with: [`PAGE_SIZE`] rows, within the
/// deployment's ceiling ([`SearchConfig::page_within_ceiling`]) — a scroll
/// page above it is refused, never cut (#2591).
#[must_use]
pub fn page_size(search: &SearchConfig) -> usize {
    search.page_within_ceiling(PAGE_SIZE)
}

/// What an export reads: the collection, its row filter and its page size.
struct Scan<'a> {
    col: &'a VectorCollection,
    filter: Option<&'a Filter>,
    page: usize,
}

/// Parses a `--where` clause into a [`Filter`].
///
/// The clause is wrapped in `SELECT * FROM export WHERE {clause}` and parsed
/// as a full query. The parsed query must equal the bare
/// `SELECT * FROM export` apart from its `where_clause` — any `LIMIT`,
/// `ORDER BY`, `WITH`, `MATCH` clause or second statement smuggled past the
/// keyword would otherwise be silently ignored.
///
/// # Errors
///
/// Rejects an unparseable clause, extra query structure, or a condition a
/// row-level predicate cannot express (vector search, `similarity()`,
/// `MATCH`, `$parameter`, subqueries).
pub fn parse_where_filter(clause: &str) -> Result<Filter> {
    let mut parsed = Parser::parse(&format!("SELECT * FROM export WHERE {clause}"))
        .map_err(|e| anyhow::anyhow!("Invalid --where clause: {e}"))?;
    let condition = parsed
        .select
        .where_clause
        .take()
        .context("--where requires a filter condition")?;
    let base = Parser::parse("SELECT * FROM export")
        .map_err(|e| anyhow::anyhow!("Invalid --where clause: {e}"))?;
    anyhow::ensure!(
        parsed == base,
        "--where accepts a filter condition only (no LIMIT, ORDER BY, WITH, MATCH or extra statements)"
    );
    Filter::try_from_where(condition).map_err(|e| anyhow::anyhow!("Invalid --where clause: {e}"))
}

/// Iterates the scanned points page by page, applying the scan's filter.
fn for_each_point<F>(scan: &Scan<'_>, mut visit: F) -> Result<()>
where
    F: FnMut(&Point) -> Result<()>,
{
    let mut cursor = None;
    loop {
        let batch = scan
            .col
            .scroll_batch(cursor, scan.page, scan.filter)
            .map_err(|e| anyhow::anyhow!("Export scan failed: {e}"))?;
        for point in &batch.points {
            visit(point)?;
        }
        match batch.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(())
}

/// Writes one element of a pretty JSON array, after its opening bracket or the
/// comma that parts it from the one before.
fn write_element<W: Write>(out: &mut W, first: bool, record: &serde_json::Value) -> Result<()> {
    writeln!(out, "{}", if first { "[" } else { "," })?;
    let pretty = serde_json::to_string_pretty(record)?;
    write!(out, "  {}", pretty.replace('\n', "\n  "))?;
    Ok(())
}

/// Streams records as a pretty JSON array, byte-identical to
/// `serde_json::to_string_pretty` of the full `Vec<Value>`.
fn write_json<W: Write>(mut out: W, scan: &Scan<'_>, include_vectors: bool) -> Result<usize> {
    let mut count = 0usize;
    for_each_point(scan, |point| {
        let record = helpers::point_to_export_record(point, include_vectors);
        write_element(&mut out, count == 0, &record)?;
        count += 1;
        Ok(())
    })?;
    if count == 0 {
        writeln!(out, "[]")?;
    } else {
        writeln!(out, "\n]")?;
    }
    Ok(count)
}

/// Streams records as JSON Lines (one compact object per line).
fn write_jsonl<W: Write>(mut out: W, scan: &Scan<'_>, include_vectors: bool) -> Result<usize> {
    let mut count = 0usize;
    for_each_point(scan, |point| {
        let record = helpers::point_to_export_record(point, include_vectors);
        serde_json::to_writer(&mut out, &record)?;
        writeln!(out)?;
        count += 1;
        Ok(())
    })
    .map(|()| count)
}

/// The columns of a CSV export.
struct CsvColumns {
    vector: bool,
    /// Whether a point of the export stores a sparse vector, or its payload
    /// has a key of that name: an import takes the first column for the
    /// sparse vectors, and the second for the key.
    sparse: bool,
    /// The union of the payloads' top-level keys.
    payload: Vec<String>,
}

impl CsvColumns {
    fn header(&self) -> impl Iterator<Item = &str> {
        let given = |given: bool, name: &'static str| given.then_some(name);
        let structural = [
            Some("id"),
            given(self.vector, "vector"),
            given(self.sparse, helpers::SPARSE_COLUMN),
        ];
        let payload = self.payload.iter().map(String::as_str);
        structural.into_iter().flatten().chain(payload)
    }
}

/// Reads the scan once for the columns its points fill.
fn csv_columns(scan: &Scan<'_>, include_vectors: bool) -> Result<CsvColumns> {
    let mut keys = BTreeSet::new();
    let mut sparse = false;
    for_each_point(scan, |point| {
        sparse |= point.sparse_vectors.is_some();
        if let Some(map) = point.payload.as_ref().and_then(|p| p.as_object()) {
            keys.extend(map.keys().cloned());
        }
        Ok(())
    })?;
    Ok(CsvColumns {
        vector: include_vectors,
        sparse: include_vectors && (sparse || keys.contains(helpers::SPARSE_COLUMN)),
        payload: keys.into_iter().collect(),
    })
}

/// Renders one payload value as a CSV cell: scalars inline, nested values
/// as compact JSON, missing keys empty.
fn csv_cell(payload: &Point, key: &str) -> String {
    let Some(map) = payload.payload.as_ref().and_then(|p| p.as_object()) else {
        return String::new();
    };
    match map.get(key) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(v) => serde_json::to_string(v).unwrap_or_default(),
        None => String::new(),
    }
}

/// The CSV cells of one point, in the header's order.
fn csv_row(point: &Point, columns: &CsvColumns) -> Result<Vec<String>> {
    let mut row = vec![point.id.to_string()];
    if columns.vector {
        row.push(serde_json::to_string(&point.vector)?);
    }
    if columns.sparse {
        let vectors = point.sparse_vectors.as_ref();
        row.push(vectors.map_or_else(|| Ok(String::new()), serde_json::to_string)?);
    }
    row.extend(columns.payload.iter().map(|key| csv_cell(point, key)));
    Ok(row)
}

/// Streams records as CSV: `id`, `vector` (JSON array) when included,
/// `sparse_vectors` (JSON object by index name) when a point stores one or has
/// a payload key of that name, then one column per payload key. `data import`
/// reads this layout back, the remaining columns as the payload.
fn write_csv<W: Write>(out: W, scan: &Scan<'_>, include_vectors: bool) -> Result<usize> {
    let columns = csv_columns(scan, include_vectors)?;
    let mut writer = csv::Writer::from_writer(out);

    writer.write_record(columns.header())?;

    let mut count = 0usize;
    for_each_point(scan, |point| {
        writer.write_record(csv_row(point, &columns)?)?;
        count += 1;
        Ok(())
    })?;
    writer.flush()?;
    Ok(count)
}

/// Exports `col` to `path` in `format`, scrolling `page` rows at a time
/// ([`page_size`]); returns the number of records written.
///
/// # Errors
///
/// Propagates scan and write failures. The file is created before the scan
/// starts; a mid-export error leaves a partial file.
pub fn export_collection(
    col: &VectorCollection,
    path: &Path,
    format: ExportFormatArg,
    include_vectors: bool,
    filter: Option<&Filter>,
    page: usize,
) -> Result<usize> {
    let file = std::fs::File::create(path)
        .with_context(|| format!("Failed to create {}", path.display()))?;
    let out = BufWriter::with_capacity(128 * 1024, file);
    let scan = Scan { col, filter, page };
    match format {
        ExportFormatArg::Json => write_json(out, &scan, include_vectors),
        ExportFormatArg::Jsonl => write_jsonl(out, &scan, include_vectors),
        ExportFormatArg::Csv => write_csv(out, &scan, include_vectors),
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod export_tests;
