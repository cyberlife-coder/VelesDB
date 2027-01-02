//! Redis Vector Search connector (native RESP protocol).
//!
//! This module provides a connector for importing vectors from Redis Stack
//! with RediSearch module (`FT.SEARCH`). Uses the native RESP protocol via the
//! `redis` crate instead of HTTP. Supports both Redis Cloud and self-hosted.

use async_trait::async_trait;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::config::RedisConfig;
use crate::connectors::common::{
    build_numeric_offset_batch, extract_payload_from_hashmap, normalise_metric,
    parse_vector_from_json,
};
use crate::connectors::{ExtractedBatch, ExtractedPoint, FieldInfo, SourceConnector, SourceSchema};
use crate::error::{Error, Result};

type SharedConnection = Arc<Mutex<redis::aio::MultiplexedConnection>>;

/// Redis Vector Search connector.
pub struct RedisConnector {
    config: RedisConfig,
    schema: Option<SourceSchema>,
    connection: Option<SharedConnection>,
}

impl RedisConnector {
    /// Creates a new Redis connector.
    #[must_use]
    pub fn new(config: RedisConfig) -> Self {
        Self {
            config,
            schema: None,
            connection: None,
        }
    }

    /// Parses a vector from Redis document attributes.
    ///
    /// Redis stores vectors as JSON arrays or delimited strings.
    /// The array case delegates to the shared `parse_vector_from_json` helper;
    /// the string case is Redis-specific (comma/space-separated floats).
    #[cfg(test)]
    pub(crate) fn parse_vector(
        &self,
        attrs: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<f32>> {
        let vector_value = attrs.get(&self.config.vector_field).ok_or_else(|| {
            Error::Extraction(format!(
                "Vector field '{}' not found in document",
                self.config.vector_field
            ))
        })?;

        match vector_value {
            serde_json::Value::Array(_) => {
                parse_vector_from_json(vector_value, &self.config.vector_field)
            }
            serde_json::Value::String(s) => s
                .split([',', ' '])
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.trim()
                        .parse::<f32>()
                        .map_err(|_| Error::Extraction("Invalid vector element".to_string()))
                })
                .collect(),
            _ => Err(Error::Extraction(format!(
                "Vector field '{}' has unsupported format",
                self.config.vector_field
            ))),
        }
    }

    /// Extracts ID from Redis document key by stripping the configured prefix.
    #[cfg(test)]
    pub(crate) fn extract_id(&self, key: &str) -> String {
        key.strip_prefix(&self.config.key_prefix)
            .unwrap_or(key)
            .to_string()
    }

    /// Extracts payload from Redis document attributes, excluding the vector field.
    #[cfg(test)]
    pub(crate) fn extract_payload(
        &self,
        attrs: &HashMap<String, serde_json::Value>,
    ) -> HashMap<String, serde_json::Value> {
        extract_payload_from_hashmap(
            attrs,
            &[&self.config.vector_field],
            &self.config.payload_fields,
        )
    }

    /// Opens a multiplexed async Redis connection with optional AUTH.
    async fn open_connection(&self) -> Result<redis::aio::MultiplexedConnection> {
        let client = redis::Client::open(self.config.url.as_str())
            .map_err(|e| Error::SourceConnection(format!("Redis client error: {e}")))?;

        let mut con = client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| Error::SourceConnection(format!("Redis connect failed: {e}")))?;

        if let Some(password) = &self.config.password {
            redis::cmd("AUTH")
                .arg(password.as_str())
                .query_async::<()>(&mut con)
                .await
                .map_err(|e| Error::SourceConnection(format!("Redis auth failed: {e}")))?;
        }

        Ok(con)
    }

    /// Returns a lock guard for the cached multiplexed connection.
    ///
    /// # Errors
    ///
    /// Returns `Error::SourceConnection` if `connect()` has not been called.
    async fn acquire_connection(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, redis::aio::MultiplexedConnection>> {
        let shared = self
            .connection
            .as_ref()
            .ok_or_else(|| Error::SourceConnection("Not connected to Redis".to_string()))?;
        Ok(shared.lock().await)
    }

    /// Replaces a dropped cached connection with a fresh one.
    ///
    /// `ft_search_batch_error` makes a dropped or refused connection
    /// retryable; a `MultiplexedConnection` does not reconnect by itself, so
    /// the retry can only succeed on a new one. If reconnecting fails too,
    /// the dead connection stays and the next attempt tries again.
    async fn replace_connection(&self, con: &mut redis::aio::MultiplexedConnection) {
        match self.open_connection().await {
            Ok(fresh) => *con = fresh,
            Err(e) => tracing::warn!("Redis reconnect failed, the next attempt retries: {e}"),
        }
    }

    /// Detects the vector dimension by fetching a single document from the index.
    async fn detect_dimension(&self, con: &mut redis::aio::MultiplexedConnection) -> Result<usize> {
        let resp: redis::Value = redis::cmd("FT.SEARCH")
            .arg(&self.config.index)
            .arg("*")
            .arg("LIMIT")
            .arg(0_u64)
            .arg(1_u64)
            .arg("RETURN")
            .arg(1_u32)
            .arg(&self.config.vector_field)
            .query_async(con)
            .await
            .map_err(|e| Error::SourceConnection(format!("FT.SEARCH sample failed: {e}")))?;

        let points =
            parse_ft_search_response(&resp, &self.config.vector_field, &self.config.key_prefix)?;

        let first = points
            .first()
            .ok_or_else(|| Error::Extraction("No documents found in Redis index".to_string()))?;

        Ok(first.vector.len())
    }

    /// Fetches index metadata via `FT.INFO`: total document count,
    /// field definitions, and the distance metric of the vector field.
    async fn fetch_index_info(
        &self,
        con: &mut redis::aio::MultiplexedConnection,
    ) -> Result<(u64, Vec<FieldInfo>, Option<String>)> {
        let resp: redis::Value = redis::cmd("FT.INFO")
            .arg(&self.config.index)
            .query_async(con)
            .await
            .map_err(|e| Error::SourceConnection(format!("FT.INFO failed: {e}")))?;

        parse_ft_info_response(&resp, &self.config.vector_field)
    }

    /// Normalise a Redis `DISTANCE_METRIC` value to the VelesDB core
    /// vocabulary so `Pipeline::check_metric_fidelity` can compare it
    /// against a destination collection's metric.
    ///
    /// RediSearch exposes `COSINE`, `L2`, and `IP` (inner product).
    /// VelesDB core uses `cosine`, `euclidean`, and `dot`. The mapping
    /// is straightforward: `L2` → `euclidean`, `IP` → `dot`,
    /// `COSINE` → `cosine`. Unknown labels are lowercased and returned
    /// verbatim so mismatch errors stay actionable.
    fn normalise_redis_metric(raw: &str) -> String {
        normalise_metric(raw, &[("l2", "euclidean"), ("ip", "dot")])
    }
}

#[async_trait]
impl SourceConnector for RedisConnector {
    fn source_type(&self) -> &'static str {
        "redis"
    }

    async fn connect(&mut self) -> Result<()> {
        crate::connectors::common::validate_url(&self.config.url)?;

        let mut con = self.open_connection().await?;

        let dimension = self.detect_dimension(&mut con).await?;
        let (num_docs, fields, raw_metric) = self.fetch_index_info(&mut con).await?;
        let metric = raw_metric.as_deref().map(Self::normalise_redis_metric);

        self.schema = Some(SourceSchema {
            source_type: "redis".to_string(),
            collection: self.config.index.clone(),
            dimension,
            total_count: Some(num_docs),
            fields,
            vector_column: Some(self.config.vector_field.clone()),
            id_column: None,
            metric,
        });
        self.connection = Some(Arc::new(Mutex::new(con)));

        Ok(())
    }

    async fn get_schema(&self) -> Result<SourceSchema> {
        crate::connectors::common::cached_schema(&self.schema)
    }

    async fn extract_batch(
        &self,
        offset: Option<serde_json::Value>,
        batch_size: usize,
    ) -> Result<ExtractedBatch> {
        let offset_num = offset.and_then(|v| v.as_u64()).unwrap_or(0);
        let query = self.config.filter.as_deref().unwrap_or("*");

        let mut con = self.acquire_connection().await?;

        let result: redis::RedisResult<redis::Value> = build_ft_search_cmd(
            &self.config.index,
            query,
            offset_num,
            batch_size,
            &self.config.vector_field,
            &self.config.payload_fields,
        )
        .query_async(&mut *con)
        .await;
        let resp = match result {
            Ok(resp) => resp,
            Err(e) => {
                if e.is_connection_dropped() || e.is_connection_refusal() {
                    self.replace_connection(&mut con).await;
                }
                return Err(ft_search_batch_error(e));
            }
        };
        drop(con);

        let points =
            parse_ft_search_response(&resp, &self.config.vector_field, &self.config.key_prefix)?;

        Ok(build_numeric_offset_batch(points, batch_size, offset_num))
    }

    async fn close(&mut self) -> Result<()> {
        self.connection = None;
        self.schema = None;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// RESP helpers
// ---------------------------------------------------------------------------

/// Builds a `FT.SEARCH` command with the requested fields.
fn build_ft_search_cmd(
    index: &str,
    query: &str,
    offset: u64,
    limit: usize,
    vector_field: &str,
    payload_fields: &[String],
) -> redis::Cmd {
    let mut cmd = redis::cmd("FT.SEARCH");
    cmd.arg(index)
        .arg(query)
        .arg("LIMIT")
        .arg(offset)
        .arg(limit);

    // Determine which fields to return.
    let return_fields: Vec<&str> = if payload_fields.is_empty() {
        // Return everything -- omit RETURN clause entirely so Redis returns all.
        return cmd;
    } else {
        let mut fields: Vec<&str> = payload_fields.iter().map(String::as_str).collect();
        if !fields.contains(&vector_field) {
            fields.push(vector_field);
        }
        fields
    };

    cmd.arg("RETURN")
        .arg(return_fields.len())
        .arg(&return_fields);
    cmd
}

/// Decodes a Redis little-endian float32 vector blob.
///
/// RediSearch stores VECTOR fields as raw bytes (LE f32 sequence).
pub fn decode_vector_blob(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|b| {
            let arr: [u8; 4] = b.try_into().unwrap_or([0; 4]);
            f32::from_le_bytes(arr)
        })
        .collect()
}

/// Classifies an `FT.SEARCH` failure during extraction.
///
/// A timed-out, refused or dropped connection becomes the I/O error it is,
/// so `retry::with_retry` retries the batch; anything else (bad query,
/// missing index) is an extraction error and is not retried.
fn ft_search_batch_error(e: redis::RedisError) -> Error {
    use std::io::ErrorKind;
    let message = format!("FT.SEARCH batch failed: {e}");
    let kind = if e.is_timeout() {
        ErrorKind::TimedOut
    } else if e.is_connection_refusal() {
        ErrorKind::ConnectionRefused
    } else if e.is_connection_dropped() {
        ErrorKind::ConnectionReset
    } else {
        return Error::Extraction(message);
    };
    Error::Io(std::io::Error::new(kind, message))
}

/// Parses a `FT.SEARCH` RESP response into extracted points.
///
/// The RESP format returned by `FT.SEARCH` is:
/// ```text
/// [total: Int, key: BulkStr, [field, val, field, val, ...], key, [...], ...]
/// ```
///
/// # Errors
///
/// Returns `Error::Extraction` if the response structure is unexpected.
pub fn parse_ft_search_response(
    resp: &redis::Value,
    vector_field: &str,
    key_prefix: &str,
) -> Result<Vec<ExtractedPoint>> {
    let items = match resp {
        redis::Value::Array(arr) => arr,
        _ => {
            return Err(Error::Extraction(
                "FT.SEARCH: expected Array response".to_string(),
            ));
        }
    };

    // First element is the total count.
    if items.is_empty() {
        return Err(Error::Extraction(
            "FT.SEARCH: empty response array".to_string(),
        ));
    }

    // items[0] = total count (Int). If total is 0, return empty.
    let total = extract_int(&items[0]).unwrap_or(0);
    if total == 0 {
        return Ok(Vec::new());
    }

    // Remaining elements alternate: key (BulkString), field-values (Array).
    let mut points = Vec::new();
    let mut idx = 1;
    while idx + 1 < items.len() {
        let key = extract_bulk_string(&items[idx]).unwrap_or_default();
        idx += 1;

        let attrs = parse_field_value_pairs(&items[idx], vector_field)?;
        idx += 1;

        let id = key.strip_prefix(key_prefix).unwrap_or(&key).to_string();

        let vector = extract_vector_from_attrs(&attrs, vector_field)?;
        let payload = build_payload(&attrs, vector_field);

        points.push(ExtractedPoint {
            id,
            vector,
            payload,
            sparse_vectors: BTreeMap::new(),
        });
    }

    Ok(points)
}

/// Parses field-value pairs from a RESP Array into a `HashMap`.
///
/// The `vector_field` name is used to intercept raw binary blobs before
/// `resp_value_to_json` converts them into unusable `<binary:N bytes>` placeholders.
fn parse_field_value_pairs(
    value: &redis::Value,
    vector_field: &str,
) -> Result<HashMap<String, serde_json::Value>> {
    let pairs = match value {
        redis::Value::Array(arr) => arr,
        _ => {
            return Err(Error::Extraction(
                "FT.SEARCH: expected Array for field-value pairs".to_string(),
            ));
        }
    };

    let mut attrs = HashMap::new();
    let mut i = 0;
    while i + 1 < pairs.len() {
        let field_name = extract_bulk_string(&pairs[i]).unwrap_or_default();
        let field_value = decode_resp_field(&pairs[i + 1], &field_name, vector_field);
        attrs.insert(field_name, field_value);
        i += 2;
    }
    Ok(attrs)
}

/// Converts a RESP field value to JSON, intercepting binary vector blobs.
///
/// RediSearch stores VECTOR fields as raw little-endian f32 bytes by default.
/// When the vector field contains a non-UTF-8 `BulkString`, this calls
/// `decode_vector_blob` and returns a JSON array instead of an unusable
/// `<binary:N bytes>` placeholder.
fn decode_resp_field(
    value: &redis::Value,
    field_name: &str,
    vector_field: &str,
) -> serde_json::Value {
    // Use field name, not byte content, to identify vector fields.
    // The UTF-8 heuristic failed for zero-vectors (valid UTF-8 bytes).
    if field_name == vector_field {
        if let redis::Value::BulkString(bytes) = value {
            let floats = decode_vector_blob(bytes);
            return serde_json::Value::Array(
                floats.into_iter().map(|f| serde_json::json!(f)).collect(),
            );
        }
    }
    resp_value_to_json(value)
}

/// Extracts a vector from document attributes.
///
/// Handles three formats: JSON array, comma/space-separated string, and raw LE f32 blob.
fn extract_vector_from_attrs(
    attrs: &HashMap<String, serde_json::Value>,
    vector_field: &str,
) -> Result<Vec<f32>> {
    let value = attrs.get(vector_field).ok_or_else(|| {
        Error::Extraction(format!(
            "Vector field '{vector_field}' not found in document"
        ))
    })?;

    match value {
        serde_json::Value::Array(_) => parse_vector_from_json(value, vector_field),
        serde_json::Value::String(s) => {
            // Try JSON array parse first (e.g., "[1.0, 2.0]").
            if let Ok(parsed) = serde_json::from_str::<Vec<f32>>(s) {
                return Ok(parsed);
            }
            // Try comma/space-separated floats.
            parse_delimited_vector(s)
        }
        // Binary blob stored as raw bytes (from RESP BulkString decoded as latin-1).
        _ => Err(Error::Extraction(format!(
            "Vector field '{vector_field}' has unsupported JSON format"
        ))),
    }
}

/// Parses a comma-or-space-separated float string into a vector.
fn parse_delimited_vector(s: &str) -> Result<Vec<f32>> {
    s.split([',', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.trim()
                .parse::<f32>()
                .map_err(|_| Error::Extraction("Invalid vector element".to_string()))
        })
        .collect()
}

/// Builds the payload `HashMap`, excluding the vector field.
fn build_payload(
    attrs: &HashMap<String, serde_json::Value>,
    vector_field: &str,
) -> HashMap<String, serde_json::Value> {
    extract_payload_from_hashmap(attrs, &[vector_field], &[])
}

/// Parses a `FT.INFO` RESP response to extract `num_docs` and field definitions.
///
/// `FT.INFO` returns a flat alternating key/value list:
/// `["index_name", "...", "num_docs", "42", ..., "attributes", [...], ...]`
///
/// # Errors
///
/// Returns `Error::Extraction` if the response cannot be parsed.
fn parse_ft_info_response(
    resp: &redis::Value,
    vector_field: &str,
) -> Result<(u64, Vec<FieldInfo>, Option<String>)> {
    let items = match resp {
        redis::Value::Array(arr) => arr,
        _ => {
            return Err(Error::Extraction(
                "FT.INFO: expected Array response".to_string(),
            ));
        }
    };

    let num_docs = find_info_int(items, "num_docs").unwrap_or(0);
    let fields = extract_attributes(items, vector_field);
    let metric = extract_vector_distance_metric(items, vector_field);

    Ok((num_docs, fields, metric))
}

/// Extracts the `DISTANCE_METRIC` attribute from the vector field
/// definition inside an `FT.INFO` response.
///
/// RediSearch stores `distance_metric` as part of the attribute array
/// for the vector field (alternating `[key, value, ...]` layout).
/// Returns the raw value verbatim; the connector is responsible for
/// normalisation to the VelesDB core vocabulary.
fn extract_vector_distance_metric(items: &[redis::Value], vector_field: &str) -> Option<String> {
    // Find the "attributes" key and scan each attribute array for the
    // vector field definition.
    let attrs_array = find_attributes_array(items)?;
    // Stop at the FIRST attribute that describes `vector_field` and return its
    // metric (or None) — do not keep scanning later attributes, matching the
    // pre-refactor behavior on responses with duplicate identifiers.
    let attr = attrs_array
        .iter()
        .find(|attr| attr_matches_field(attr, vector_field))?;
    metric_from_attr(attr)
}

/// Returns the value array following the `"attributes"` key in a flat
/// `FT.INFO` response, if present.
fn find_attributes_array(items: &[redis::Value]) -> Option<&[redis::Value]> {
    let mut i = 0;
    while i + 1 < items.len() {
        if extract_bulk_string(&items[i]).as_deref() == Some("attributes") {
            if let redis::Value::Array(attrs_array) = &items[i + 1] {
                return Some(attrs_array);
            }
            return None;
        }
        i += 2;
    }
    None
}

/// Returns true if `attr` is an attribute array whose `identifier` equals
/// `vector_field`.
fn attr_matches_field(attr: &redis::Value, vector_field: &str) -> bool {
    let redis::Value::Array(parts) = attr else {
        return false;
    };
    find_string_after(parts, "identifier").as_deref() == Some(vector_field)
}

/// Extracts the distance metric value from an attribute array (already known to
/// describe the target field). Returns `None` if no metric key is present.
fn metric_from_attr(attr: &redis::Value) -> Option<String> {
    let redis::Value::Array(parts) = attr else {
        return None;
    };
    find_string_after(parts, "distance_metric")
        .or_else(|| find_string_after(parts, "DISTANCE_METRIC"))
}

/// Finds a numeric value by key in a flat key-value RESP list.
///
/// `FT.INFO` returns alternating `[key, value, key, value, ...]` pairs,
/// so we advance by 2 to stay on key positions.
fn find_info_int(items: &[redis::Value], key: &str) -> Option<u64> {
    let mut i = 0;
    while i + 1 < items.len() {
        if extract_bulk_string(&items[i]).as_deref() == Some(key) {
            // Value can be Int or BulkString (stringified number).
            if let Some(n) = extract_int(&items[i + 1]) {
                return Some(n);
            }
            if let Some(s) = extract_bulk_string(&items[i + 1]) {
                return s.parse().ok();
            }
        }
        i += 2;
    }
    None
}

/// Extracts attribute/field definitions from the `FT.INFO` response.
fn extract_attributes(items: &[redis::Value], vector_field: &str) -> Vec<FieldInfo> {
    let mut fields = Vec::new();

    // Find the "attributes" key in the flat list.
    // FT.INFO returns alternating [key, value, ...] — advance by 2 to stay on keys.
    let mut i = 0;
    while i + 1 < items.len() {
        if extract_bulk_string(&items[i]).as_deref() == Some("attributes") {
            if let redis::Value::Array(attrs_array) = &items[i + 1] {
                for attr in attrs_array {
                    if let Some(info) = parse_single_attribute(attr, vector_field) {
                        fields.push(info);
                    }
                }
            }
            break;
        }
        i += 2;
    }

    fields
}

/// Parses a single attribute definition from `FT.INFO`.
///
/// Each attribute is a flat array: `["identifier", "name", "type", "TEXT", ...]`
fn parse_single_attribute(attr: &redis::Value, vector_field: &str) -> Option<FieldInfo> {
    let parts = match attr {
        redis::Value::Array(arr) => arr,
        _ => return None,
    };

    let identifier = find_string_after(parts, "identifier")?;

    // Skip the vector field itself.
    if identifier == vector_field {
        return None;
    }

    let attr_type = find_string_after(parts, "type").unwrap_or_else(|| "unknown".to_string());

    Some(FieldInfo {
        name: identifier,
        field_type: attr_type,
        indexed: true,
    })
}

/// Finds the string value immediately after a given key in a flat key-value array.
///
/// Attribute arrays use the same alternating `[key, value, ...]` layout as `FT.INFO`,
/// so we advance by 2 to stay on key positions.
fn find_string_after(parts: &[redis::Value], key: &str) -> Option<String> {
    let mut j = 0;
    while j + 1 < parts.len() {
        if extract_bulk_string(&parts[j]).as_deref() == Some(key) {
            return extract_bulk_string(&parts[j + 1]);
        }
        j += 2;
    }
    None
}

// ---------------------------------------------------------------------------
// Low-level RESP value extractors
// ---------------------------------------------------------------------------

/// Extracts a `String` from a `redis::Value::BulkString`.
fn extract_bulk_string(value: &redis::Value) -> Option<String> {
    match value {
        redis::Value::BulkString(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        redis::Value::SimpleString(s) => Some(s.clone()),
        // Some Redis versions return status strings.
        _ => None,
    }
}

/// Extracts a `u64` from a `redis::Value::Int`.
fn extract_int(value: &redis::Value) -> Option<u64> {
    match value {
        redis::Value::Int(n) => u64::try_from(*n).ok(),
        _ => None,
    }
}

/// Converts a `redis::Value` to a `serde_json::Value` for payload storage.
fn resp_value_to_json(value: &redis::Value) -> serde_json::Value {
    match value {
        redis::Value::BulkString(bytes) => {
            // Preserve the original string type — do not coerce "42" to 42 or
            // "true" to true, as that would silently corrupt metadata (e.g. zip codes).
            match std::str::from_utf8(bytes) {
                Ok(s) => serde_json::Value::String(s.to_owned()),
                Err(_) => serde_json::Value::String(format!("<binary:{} bytes>", bytes.len())),
            }
        }
        redis::Value::SimpleString(s) => serde_json::Value::String(s.clone()),
        redis::Value::Int(n) => serde_json::json!(n),
        redis::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(resp_value_to_json).collect())
        }
        redis::Value::Nil => serde_json::Value::Null,
        _ => serde_json::Value::Null,
    }
}

#[cfg(test)]
#[path = "redis_tests.rs"]
mod tests;
