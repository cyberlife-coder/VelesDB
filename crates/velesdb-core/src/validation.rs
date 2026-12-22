//! Unified validation helpers.
//!
//! Centralizes dimension range checks, collection name validation, and
//! mismatch validation used across collection creation, CRUD, and search paths.

use crate::error::{Error, Result};

/// Maximum allowed length for a collection name.
pub const MAX_COLLECTION_NAME_LENGTH: usize = 128;

/// Minimum valid vector dimension.
pub const MIN_DIMENSION: usize = 1;

/// Maximum valid vector dimension (65,536 — covers all known embedding models).
pub const MAX_DIMENSION: usize = 65_536;

/// Validates that a vector dimension is within the allowed range.
///
/// # Errors
///
/// Returns [`Error::InvalidDimension`] if `dimension` is outside
/// [`MIN_DIMENSION`]`..=`[`MAX_DIMENSION`].
pub fn validate_dimension(dimension: usize) -> Result<()> {
    if !(MIN_DIMENSION..=MAX_DIMENSION).contains(&dimension) {
        return Err(Error::InvalidDimension {
            dimension,
            min: MIN_DIMENSION,
            max: MAX_DIMENSION,
        });
    }
    Ok(())
}

/// Validates that a vector's actual dimension matches the expected dimension.
///
/// # Errors
///
/// Returns [`crate::error::Error::DimensionMismatch`] if `actual != expected`.
pub fn validate_dimension_match(expected: usize, actual: usize) -> Result<()> {
    if actual != expected {
        return Err(Error::DimensionMismatch { expected, actual });
    }
    Ok(())
}

/// Validates that every component of a dense vector is finite.
///
/// A `NaN` or an infinity has no meaning as a vector component, and letting one
/// reach storage is not a garbage-in-garbage-out problem — it is persistent
/// corruption. NaN compares `false` against everything, so a single stored NaN
/// makes HNSW's ordering arbitrary for *every subsequent query*, not just the
/// one that inserted it.
///
/// It also makes the distance kernels disagree with themselves. On x86,
/// `jaccard_similarity_native` returns a finite score when the NaN is in the
/// first argument and `NaN` when it is in the second, from dimension 8 upward —
/// because `_mm256_min_ps(a, b)` yields `b` when either operand is NaN, while
/// the scalar path's `f32::min` returns whichever operand is *not* NaN. Jaccard
/// is symmetric by definition, so that is a contract violation reachable from
/// stored data. `simd_native::nan_contract_tests` pins the measurement.
///
/// Rather than branch on NaN inside the hot SIMD loops — which would cost every
/// well-formed query to serve a malformed one — the value is refused here, at
/// the cold boundary. The sparse ingest path already refuses non-finite values
/// (`api_types::requests`); this is the dense path catching up.
///
/// # Errors
///
/// Returns [`crate::error::Error::InvalidVector`] naming the first offending
/// index and its value.
pub fn validate_vector_is_finite(vector: &[f32]) -> Result<()> {
    for (index, &value) in vector.iter().enumerate() {
        if !value.is_finite() {
            return Err(Error::InvalidVector(format!(
                "vector component at index {index} is not finite: {value}"
            )));
        }
    }
    Ok(())
}

/// Validates that a sparse vector pairs every index with a value.
///
/// `SparseVector`'s fields are public and its `Deserialize` is derived, so a
/// caller can hand over `indices` and `values` of different lengths. The
/// sparse WAL declares a frame from `indices.len()` and writes one pair per
/// zipped element: an unpaired index makes the frame shorter than it says,
/// and replay reads the next frame's bytes as this one's.
/// [`SparseVector::try_from_parallel`](crate::sparse_index::SparseVector::try_from_parallel)
/// refuses the same input with the same error, so every surface that pairs
/// two arrays answers alike.
///
/// # Errors
///
/// Returns [`crate::error::Error::InvalidVector`] with both lengths.
pub fn validate_sparse_vector_is_paired(vector: &crate::sparse_index::SparseVector) -> Result<()> {
    validate_sparse_parts_are_paired(&vector.indices, &vector.values)
}

/// The pairing rule of [`validate_sparse_vector_is_paired`], on the two
/// arrays before they make a sparse vector.
pub(crate) fn validate_sparse_parts_are_paired(indices: &[u32], values: &[f32]) -> Result<()> {
    if indices.len() == values.len() {
        return Ok(());
    }
    Err(Error::InvalidVector(format!(
        "sparse vector has {} indices but {} values",
        indices.len(),
        values.len()
    )))
}

/// Validates that every weight of a sparse vector is finite.
///
/// The sparse twin of [`validate_vector_is_finite`]: a `NaN` weight makes
/// every score that touches its term `NaN`, and an infinite one swamps them,
/// whether it sits in a stored document or in a query. Only the REST request
/// parser refused them; the engine boundary now does, for every surface.
///
/// # Errors
///
/// Returns [`crate::error::Error::InvalidVector`] naming the first offending
/// term and its weight.
pub fn validate_sparse_vector_is_finite(vector: &crate::sparse_index::SparseVector) -> Result<()> {
    for (&term, &weight) in vector.indices.iter().zip(&vector.values) {
        if !weight.is_finite() {
            return Err(Error::InvalidVector(format!(
                "sparse weight of term {term} is not finite: {weight}"
            )));
        }
    }
    Ok(())
}

/// Dense/text blend of a hybrid search when the caller supplies none.
pub const DEFAULT_HYBRID_VECTOR_WEIGHT: f32 = 0.5;

/// Resolves a hybrid search's dense/text blend: the caller's `vector_weight`
/// (or [`DEFAULT_HYBRID_VECTOR_WEIGHT`]), clamped to `0.0..=1.0`.
///
/// The one validator for every hybrid blend — the collection's RRF fusion and
/// the WASM store's score blend both call it — because the clamp alone is not
/// a guard: `f32::NAN.clamp(0.0, 1.0)` is `NaN`, which turns every fused score
/// into `NaN` and the ranking arbitrary. A non-finite weight is refused rather
/// than given a meaning; an infinity is refused with it, since "infinitely
/// dense" is a caller error, not a request for `1.0`.
///
/// # Errors
///
/// Returns [`Error::Config`] when `vector_weight` is `NaN` or infinite.
pub fn resolve_hybrid_vector_weight(vector_weight: Option<f32>) -> Result<f32> {
    let weight = vector_weight.unwrap_or(DEFAULT_HYBRID_VECTOR_WEIGHT);
    if !weight.is_finite() {
        return Err(Error::Config(format!(
            "hybrid vector_weight must be a finite number in 0.0..=1.0, got {weight}"
        )));
    }
    Ok(weight.clamp(0.0, 1.0))
}

/// Validates that a collection name is safe for use as a filesystem directory.
///
/// # Rules
///
/// - Must not be empty.
/// - Must not exceed [`MAX_COLLECTION_NAME_LENGTH`] characters.
/// - Must contain only ASCII alphanumeric characters, underscores, or hyphens
///   (`[a-zA-Z0-9_-]`).
/// - Must not be `.` or `..` (path traversal).
/// - Must not start with a hyphen (avoids CLI flag confusion).
/// - Must not be a Windows reserved device name (`CON`, `PRN`, `AUX`, `NUL`,
///   `COM1`–`COM9`, `LPT1`–`LPT9`).
///
/// # Errors
///
/// Returns [`Error::InvalidCollectionName`] with a human-readable reason.
///
/// # Examples
///
/// ```
/// use velesdb_core::validate_collection_name;
///
/// assert!(validate_collection_name("my_collection").is_ok());
/// assert!(validate_collection_name("docs-v2").is_ok());
/// assert!(validate_collection_name("").is_err());
/// assert!(validate_collection_name("../evil").is_err());
/// assert!(validate_collection_name("a/b").is_err());
/// ```
pub fn validate_collection_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(invalid_name(name, "must not be empty"));
    }

    if name.len() > MAX_COLLECTION_NAME_LENGTH {
        return Err(invalid_name(
            name,
            &format!("exceeds maximum length of {MAX_COLLECTION_NAME_LENGTH} characters"),
        ));
    }

    if name == "." || name == ".." {
        return Err(invalid_name(name, "path traversal is not allowed"));
    }

    if name.starts_with('-') {
        return Err(invalid_name(name, "must not start with a hyphen"));
    }

    if let Some(bad) = name.chars().find(|c| !is_valid_name_char(*c)) {
        return Err(invalid_name(
            name,
            &format!(
                "contains forbidden character '{bad}'; \
                 only ASCII letters, digits, underscores, and hyphens are allowed"
            ),
        ));
    }

    if is_windows_reserved(name) {
        return Err(invalid_name(name, "is a Windows reserved device name"));
    }

    Ok(())
}

/// Returns `true` if `c` is allowed in a collection name.
fn is_valid_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Returns `true` if `name` matches a Windows reserved device name
/// (case-insensitive).
fn is_windows_reserved(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates that a sparse index name is safe as a persistence filename
/// component.
///
/// Sparse index names arrive verbatim as the `sparse_vectors` map keys of an
/// upsert request and reach the filesystem as `sparse-{name}.{wal,snapshot,
/// meta,terms,idx}` — see `index::sparse::persistence::sparse_file_prefix`.
/// This function is the guard that keeps path separators, `..` and overlong
/// names out of that construction; the `sparse-` glue is not the guard
/// (`CodeQL` triage, issue #2593).
///
/// The empty name is valid: it selects the default, unprefixed index.
///
/// # Errors
///
/// Returns [`Error::SchemaValidation`] when `name` is non-empty and fails
/// [`validate_collection_name`]'s rules.
///
/// # Examples
///
/// ```
/// use velesdb_core::validate_sparse_index_name;
///
/// assert!(validate_sparse_index_name("").is_ok()); // default index
/// assert!(validate_sparse_index_name("title").is_ok());
/// assert!(validate_sparse_index_name("a/b").is_err());
/// assert!(validate_sparse_index_name("../x").is_err());
/// ```
pub fn validate_sparse_index_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Ok(());
    }
    validate_collection_name(name)
        .map_err(|e| Error::SchemaValidation(format!("invalid sparse index name {name:?}: {e}")))
}

/// The most arrays and objects `serde_json` reads back nested in one document.
///
/// Its parser stops at the 128th level, so a value written inside a deeper
/// JSON document is written, and then fails to decode.
pub const MAX_JSON_NESTING: usize = 127;

/// The deepest nesting of arrays and objects a stored value may have: an
/// edge's properties (the map counting as the first level) and a point's
/// payload (the payload counting as the first level).
///
/// Three levels below [`MAX_JSON_NESTING`], for the deepest JSON document
/// core writes such a value into: the agent-memory snapshot, whose envelope,
/// list and record (point or edge) hold it. Every shallower one (the payload
/// log, an edge WAL record, the edge snapshot's JSON property strings) fits.
pub const MAX_VALUE_DEPTH: usize = MAX_JSON_NESTING - 3;

/// Validates that a point payload nests no deeper than [`MAX_VALUE_DEPTH`],
/// the payload counting as the first level.
///
/// # Errors
///
/// Returns [`Error::SchemaValidation`] naming the point when it does.
#[cfg(feature = "persistence")] // Its callers, the collection ingest paths, are.
pub(crate) fn validate_payload_depth(id: u64, payload: &serde_json::Value) -> Result<()> {
    if nests_deeper_than(std::iter::once(payload), 0, MAX_VALUE_DEPTH) {
        return Err(Error::SchemaValidation(format!(
            "point {id} has a payload nested more than {MAX_VALUE_DEPTH} levels \
             deep, which cannot be persisted"
        )));
    }
    Ok(())
}

/// Whether any of `values`, each held `depth` arrays or objects deep, nests
/// past `limit` levels in all. Iterative, so a hostile depth cannot overflow
/// the stack, and it stops at the first container past the limit. Only
/// containers are queued: scalars cannot deepen the nesting.
#[cfg(feature = "persistence")] // Its callers, the graph and payload stores, are.
pub(crate) fn nests_deeper_than<'a>(
    values: impl IntoIterator<Item = &'a serde_json::Value>,
    depth: usize,
    limit: usize,
) -> bool {
    use serde_json::Value;

    let is_container = |v: &&Value| matches!(v, Value::Array(_) | Value::Object(_));
    let mut pending: Vec<(&Value, usize)> = values
        .into_iter()
        .filter(is_container)
        .map(|v| (v, depth + 1))
        .collect();
    while let Some((value, depth)) = pending.pop() {
        if depth > limit {
            return true;
        }
        match value {
            Value::Array(items) => {
                pending.extend(items.iter().filter(is_container).map(|c| (c, depth + 1)));
            }
            Value::Object(map) => {
                pending.extend(map.values().filter(is_container).map(|c| (c, depth + 1)));
            }
            _ => {}
        }
    }
    false
}

/// Convenience constructor for [`Error::InvalidCollectionName`].
fn invalid_name(name: &str, reason: &str) -> Error {
    Error::InvalidCollectionName {
        name: name.to_string(),
        reason: reason.to_string(),
    }
}

#[cfg(test)]
#[path = "validation_tests.rs"]
mod tests;
