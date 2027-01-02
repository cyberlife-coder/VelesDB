//! Helper functions for Collection result conversions.
//!
//! Extracted from collection.rs to reduce file size and improve maintainability.

use pyo3::exceptions::{
    PyKeyError, PyMemoryError, PyOverflowError, PyPermissionError, PyValueError,
};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};
use std::collections::{BTreeMap, HashMap};

use crate::exceptions::{
    CollectionDroppedError, CollectionExistsError, CollectionNotFoundError, DatabaseLockedError,
    DimensionMismatchError, EdgeExistsError,
};
use crate::utils::{extract_vector, json_to_python, python_to_json_within};
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::{Filter, Point, SearchResult};

/// Convert a `velesdb_core::Error` into the most specific Python exception available.
///
/// Maps every `VELES-XXX` variant to the semantically correct Python
/// exception type, so callers can write `except PyKeyError`,
/// `except velesdb.CollectionExistsError`, etc. instead of squinting at
/// a generic `RuntimeError` message.
///
/// # Mapping table
///
/// | VELES code | Variant                   | Python exception              |
/// |------------|---------------------------|-------------------------------|
/// | VELES-001  | `CollectionExists`        | `CollectionExistsError`       |
/// | VELES-002  | `CollectionNotFound`      | `CollectionNotFoundError`     |
/// | VELES-003  | `PointNotFound`           | `KeyError`                    |
/// | VELES-004  | `DimensionMismatch`       | `DimensionMismatchError`      |
/// | VELES-005  | `InvalidVector`           | `ValueError`                  |
/// | VELES-006  | `Storage`                 | `VelesDBError`                |
/// | VELES-007  | `Index`                   | `VelesDBError`                |
/// | VELES-008  | `IndexCorrupted`          | `VelesDBError`                |
/// | VELES-009  | `Config`                  | `ValueError`                  |
/// | VELES-010  | `Query`                   | `ValueError`                  |
/// | VELES-011  | `Io`                      | `VelesDBError`                |
/// | VELES-012  | `Serialization`           | `VelesDBError`                |
/// | VELES-013  | `Internal`                | `VelesDBError`                |
/// | VELES-014  | `VectorNotAllowed`        | `ValueError`                  |
/// | VELES-015  | `SearchNotSupported`      | `ValueError`                  |
/// | VELES-016  | `VectorRequired`          | `ValueError`                  |
/// | VELES-017  | `SchemaValidation`        | `ValueError`                  |
/// | VELES-018  | `GraphNotSupported`       | `ValueError`                  |
/// | VELES-019  | `EdgeExists`              | `EdgeExistsError`             |
/// | VELES-020  | `EdgeNotFound`            | `KeyError`                    |
/// | VELES-021  | `InvalidEdgeLabel`        | `ValueError`                  |
/// | VELES-022  | `NodeNotFound`            | `KeyError`                    |
/// | VELES-023  | `Overflow`                | `OverflowError`               |
/// | VELES-024  | `ColumnStoreError`        | `VelesDBError`                |
/// | VELES-025  | `GpuError`                | `VelesDBError`                |
/// | VELES-026  | `EpochMismatch`           | `VelesDBError`                |
/// | VELES-027  | `GuardRail`               | `VelesDBError`                |
/// | VELES-028  | `InvalidQuantizerConfig`  | `ValueError`                  |
/// | VELES-029  | `TrainingFailed`          | `VelesDBError`                |
/// | VELES-030  | `SparseIndexError`        | `VelesDBError`                |
/// | VELES-031  | `DatabaseLocked`          | `DatabaseLockedError`         |
/// | VELES-032  | `InvalidDimension`        | `ValueError`                  |
/// | VELES-033  | `AllocationFailed`        | `MemoryError`                 |
/// | VELES-034  | `InvalidCollectionName`   | `ValueError`                  |
/// | VELES-035  | `SnapshotBuildFailed`     | `VelesDBError`                |
/// | VELES-036  | `IncompatibleSchemaVersion` | `VelesDBError`              |
/// | VELES-037  | `AccessDenied`            | `PermissionError`             |
/// | VELES-038  | `QueryParameter`          | `VelesQLParameterError` (a `ValueError`) |
/// | VELES-039  | `CollectionUnopenable`    | `VelesDBError`                |
/// | VELES-040  | `CollectionDropped`       | `CollectionDroppedError`      |
/// | VELES-041  | `CollectionInUse`         | `VelesDBError`                |
///
/// The class comes from the error's code, through [`PYTHON_CLASSES`]; a
/// code the table does not list — a future variant added under the
/// `#[non_exhaustive]` attribute on `velesdb_core::Error` among them —
/// raises `VelesDBError`, so `except velesdb.VelesDBError` still catches it.
/// The message is core's, save for the lookup misses, the taken edge id and
/// the dimension mismatch ([`python_message`]).
pub fn core_err(e: velesdb_core::Error) -> PyErr {
    python_class(e.code())(python_message(&e))
}

/// A Python exception class, built from its message.
pub(crate) type PyErrClass = fn(String) -> PyErr;

/// The Python class of every `VELES-XXX` code that does not raise
/// `VelesDBError` (the mapping table on [`core_err`]). Keyed by code, so
/// `exceptions_tests` checks every variant's class and every key against
/// the codes core returns.
pub(crate) const PYTHON_CLASSES: &[(&str, PyErrClass)] = &[
    // Conflicts / lifecycle — custom VelesDB exceptions
    ("VELES-001", |m| CollectionExistsError::new_err(m)),
    ("VELES-002", |m| CollectionNotFoundError::new_err(m)),
    ("VELES-019", |m| EdgeExistsError::new_err(m)),
    ("VELES-031", |m| DatabaseLockedError::new_err(m)),
    ("VELES-040", |m| CollectionDroppedError::new_err(m)),
    // Lookup misses — Python's canonical KeyError
    ("VELES-003", |m| PyKeyError::new_err(m)),
    ("VELES-020", |m| PyKeyError::new_err(m)),
    ("VELES-022", |m| PyKeyError::new_err(m)),
    // Dimension mismatch — the only numeric arg-invalid case with its own class
    ("VELES-004", |m| DimensionMismatchError::new_err(m)),
    // A `$name` unbound or mistyped — a `ValueError` subclass of its own
    ("VELES-038", |m| {
        crate::velesql::VelesQLParameterError::new_err(m)
    }),
    // Argument / configuration invalid — ValueError
    ("VELES-005", |m| PyValueError::new_err(m)),
    ("VELES-009", |m| PyValueError::new_err(m)),
    ("VELES-010", |m| PyValueError::new_err(m)),
    ("VELES-014", |m| PyValueError::new_err(m)),
    ("VELES-015", |m| PyValueError::new_err(m)),
    ("VELES-016", |m| PyValueError::new_err(m)),
    ("VELES-017", |m| PyValueError::new_err(m)),
    ("VELES-018", |m| PyValueError::new_err(m)),
    ("VELES-021", |m| PyValueError::new_err(m)),
    ("VELES-028", |m| PyValueError::new_err(m)),
    ("VELES-032", |m| PyValueError::new_err(m)),
    ("VELES-034", |m| PyValueError::new_err(m)),
    // An observer turned the request down: not a malformed request.
    ("VELES-037", |m| PyPermissionError::new_err(m)),
    // Numeric overflow / allocation failure — specific Python builtins
    ("VELES-023", |m| PyOverflowError::new_err(m)),
    ("VELES-033", |m| PyMemoryError::new_err(m)),
];

/// The class `code` raises as: its [`PYTHON_CLASSES`] entry, else
/// `VelesDBError`, the catch-all for every engine, I/O and internal error.
fn python_class(code: &str) -> PyErrClass {
    PYTHON_CLASSES
        .iter()
        .find(|&&(listed, _)| listed == code)
        .map_or(
            crate::exceptions::VelesDBError::new_err as PyErrClass,
            |&(_, class)| class,
        )
}

/// The message a Python exception carries for `e`: core's, save for the
/// lookup misses, the taken edge id and the dimension mismatch, which read
/// without the code prefix.
fn python_message(e: &velesdb_core::Error) -> String {
    use velesdb_core::Error as E;
    match e {
        E::CollectionNotFound(name) => format!("Collection '{name}' not found"),
        E::EdgeExists(id) => format!("Edge with ID {id} already exists"),
        E::PointNotFound(id) => format!("Point {id} not found"),
        E::EdgeNotFound(id) => format!("Edge {id} not found"),
        E::NodeNotFound(id) => format!("Node {id} not found"),
        E::DimensionMismatch { expected, actual } => {
            format!("Expected {expected} dimensions, got {actual}")
        }
        _ => e.to_string(),
    }
}

/// Convert a `velesdb_core::Error::DimensionMismatch` into a `DimensionMismatchError`
/// with full collection context included in the message.
///
/// Use this variant at call-sites where the collection name is available,
/// so the error reads: "Expected 768 dimensions, got 512 (collection 'docs' requires 768-dim vectors)".
pub fn core_err_with_collection(e: velesdb_core::Error, collection_name: &str) -> PyErr {
    match &e {
        velesdb_core::Error::DimensionMismatch { expected, actual } => {
            DimensionMismatchError::new_err(format!(
                "Expected {expected} dimensions, got {actual} \
                (collection '{collection_name}' requires {expected}-dim vectors)"
            ))
        }
        _ => core_err(e),
    }
}

/// Parse a Python filter object into a VelesDB Filter.
///
/// Converts the Python dict directly to `serde_json::Value` via [`python_to_json`],
/// then deserializes into [`Filter`]. This avoids the Python `json.dumps` round-trip.
pub fn parse_filter(py: Python<'_>, filter: &Py<PyAny>) -> PyResult<Filter> {
    let json_value = crate::utils::python_to_json(py, filter)?;
    Filter::from_json_value(json_value).map_err(PyValueError::new_err)
}

/// Parse an optional Python filter object.
pub fn parse_optional_filter(
    py: Python<'_>,
    filter: Option<Py<PyAny>>,
) -> PyResult<Option<Filter>> {
    match filter {
        Some(f) => Ok(Some(parse_filter(py, &f)?)),
        None => Ok(None),
    }
}

/// Convert payload to Python object (shared helper to avoid duplication).
#[inline]
fn payload_to_python(py: Python<'_>, payload: &Option<serde_json::Value>) -> PyResult<Py<PyAny>> {
    match payload {
        Some(p) => json_to_python(py, p),
        None => Ok(py.None()),
    }
}

/// Convert a `SearchResult` to a Python dict, bypassing `HashMap` intermediary.
///
/// Uses `PyDict::new()` + `set_item()` directly and `PyString::intern()` for
/// static keys to avoid repeated string allocation.
pub fn search_result_to_dict(
    py: Python<'_>,
    result: &SearchResult,
    include_vectors: bool,
) -> PyResult<Py<PyAny>> {
    let dict = PyDict::new(py);
    // PyString::intern reuses the same Python string object across calls
    dict.set_item(PyString::intern(py, "id"), result.point.id)?;
    dict.set_item(PyString::intern(py, "score"), result.score)?;
    dict.set_item(
        PyString::intern(py, "payload"),
        payload_to_python(py, &result.point.payload)?,
    )?;
    if include_vectors {
        dict.set_item(
            PyString::intern(py, "vector"),
            result.point.vector.as_slice(),
        )?;
    }
    set_component_scores(py, &dict, result)?;
    Ok(dict.into_any().unbind())
}

/// Sets `component_scores` on `dict`: the per-component breakdown
/// (`vector_score`, `bm25_score`, ...) when the engine tagged the result —
/// hybrid, fused and text searches carry it. An untagged result gets no key.
fn set_component_scores(
    py: Python<'_>,
    dict: &Bound<'_, PyDict>,
    result: &SearchResult,
) -> PyResult<()> {
    if let Some(components) = &result.component_scores {
        let comp = PyDict::new(py);
        for (name, value) in components.iter() {
            comp.set_item(*name, *value)?;
        }
        dict.set_item(PyString::intern(py, "component_scores"), comp)?;
    }
    Ok(())
}

/// Convert a `SearchResult` to a multi-model Python dict (EPIC-031).
///
/// `vector_score` and `graph_score` are the components of those names core
/// tagged the row with, `None` when absent: core tags `vector_score` on every
/// row a vector scored (a `NEAR`, filtered or not, a `similarity()` threshold
/// or `ORDER BY similarity(field, $v)`, a hybrid, a MATCH `similarity()`), so a
/// row without one — a metadata, BM25-only or depth-ranked row — has none.
/// No search tags `graph_score` today. `fused_score` is the row's final score.
pub fn search_result_to_multimodel_dict(
    py: Python<'_>,
    result: &SearchResult,
) -> PyResult<Py<PyAny>> {
    let dict = PyDict::new(py);
    let payload_py = payload_to_python(py, &result.point.payload)?;
    set_multimodel_fields(py, &dict, result, payload_py.clone_ref(py))?;
    // Legacy fields for compatibility
    dict.set_item(PyString::intern(py, "id"), result.point.id)?;
    dict.set_item(PyString::intern(py, "score"), result.score)?;
    dict.set_item(PyString::intern(py, "payload"), payload_py)?;
    set_component_scores(py, &dict, result)?;
    Ok(dict.into_any().unbind())
}

/// Sets the multi-model fields of a row on `dict`
/// ([`search_result_to_multimodel_dict`]): `bindings` is its payload.
fn set_multimodel_fields(
    py: Python<'_>,
    dict: &Bound<'_, PyDict>,
    result: &SearchResult,
    bindings: Py<PyAny>,
) -> PyResult<()> {
    let vector_score = result.component_score("vector_score");
    let graph_score = result.component_score("graph_score");
    dict.set_item(PyString::intern(py, "node_id"), result.point.id)?;
    dict.set_item(PyString::intern(py, "vector_score"), vector_score)?;
    dict.set_item(PyString::intern(py, "graph_score"), graph_score)?;
    dict.set_item(PyString::intern(py, "fused_score"), result.score)?;
    dict.set_item(PyString::intern(py, "bindings"), bindings)?;
    dict.set_item(PyString::intern(py, "column_data"), py.None())
}

/// Convert a `Point` to a Python dict.
///
/// Omits the `vector` field when empty (e.g., graph collections
/// without embeddings) to avoid misleading empty arrays, and the
/// `sparse_vectors` field when the point stores none.
pub fn point_to_dict(py: Python<'_>, point: &Point) -> PyResult<Py<PyAny>> {
    let dict = PyDict::new(py);
    dict.set_item(PyString::intern(py, "id"), point.id)?;
    if !point.vector.is_empty() {
        let np_vector = numpy::PyArray1::from_slice(py, &point.vector);
        dict.set_item(PyString::intern(py, "vector"), np_vector)?;
    }
    dict.set_item(
        PyString::intern(py, "payload"),
        payload_to_python(py, &point.payload)?,
    )?;
    set_sparse_vectors(py, &dict, point)?;
    Ok(dict.into_any().unbind())
}

/// Convert a list of `SearchResult`s to Python dicts.
pub fn search_results_to_dicts(
    py: Python<'_>,
    results: Vec<SearchResult>,
    include_vectors: bool,
) -> PyResult<Vec<Py<PyAny>>> {
    results
        .into_iter()
        .map(|r| search_result_to_dict(py, &r, include_vectors))
        .collect()
}

/// Convert a list of `SearchResult`s to multi-model Python dicts.
pub fn search_results_to_multimodel_dicts(
    py: Python<'_>,
    results: Vec<SearchResult>,
) -> PyResult<Vec<Py<PyAny>>> {
    results
        .into_iter()
        .map(|r| search_result_to_multimodel_dict(py, &r))
        .collect()
}

/// Convert a list of (id, score) pairs to Python dicts.
pub fn id_score_pairs_to_dicts(
    py: Python<'_>,
    results: Vec<(u64, f32)>,
) -> PyResult<Vec<Py<PyAny>>> {
    results
        .into_iter()
        .map(|(id, score)| {
            let dict = PyDict::new(py);
            dict.set_item(PyString::intern(py, "id"), id)?;
            dict.set_item(PyString::intern(py, "score"), score)?;
            Ok(dict.into_any().unbind())
        })
        .collect()
}

/// The `SparseVector` of a one-row scipy sparse matrix: its stored column
/// indices and weights, paired by core's check (`try_from_parallel`). A
/// matrix of several rows holds several queries and is refused rather than
/// flattened into one.
fn scipy_sparse_vector(py: Python<'_>, obj: &Py<PyAny>) -> PyResult<SparseVector> {
    let coo = obj
        .call_method0(py, "tocoo")
        .map_err(|e| PyValueError::new_err(format!("scipy tocoo() failed: {e}")))?;
    let (rows, _cols): (usize, usize) = coo.getattr(py, "shape")?.extract(py)?;
    if rows != 1 {
        return Err(PyValueError::new_err(format!(
            "a scipy sparse query must have exactly one row, got {rows}"
        )));
    }
    let columns: Vec<i64> = coo_column(coo.bind(py), "col")?;
    let weights: Vec<f32> = coo_column(coo.bind(py), "data")?;
    let indices = columns
        .into_iter()
        .map(u32::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| PyValueError::new_err("a sparse column index must fit in u32"))?;
    SparseVector::try_from_parallel(&indices, &weights).map_err(core_err)
}

/// One array attribute (`col`, `data`) of a scipy COO matrix, via `tolist()`.
fn coo_column<'py, D: FromPyObjectOwned<'py>>(coo: &Bound<'py, PyAny>, name: &str) -> PyResult<D> {
    let column = coo.getattr(name)?.call_method0("tolist")?;
    column.extract().map_err(Into::into)
}

/// Parse a Python object into a `SparseVector`.
///
/// Accepts:
/// - A Python `dict[int, float]` mapping dimension indices to weights.
/// - A one-row scipy sparse matrix (COO/CSR/CSC), read through `tocoo()`.
///
/// Returns `PyValueError` if the object is neither format.
pub fn parse_sparse_vector(py: Python<'_>, obj: &Py<PyAny>) -> PyResult<SparseVector> {
    // Try dict[int, float] first (most common usage pattern).
    if let Ok(dict) = obj.extract::<HashMap<u32, f32>>(py) {
        let pairs: Vec<(u32, f32)> = dict.into_iter().collect();
        return Ok(SparseVector::new(pairs));
    }

    // A scipy sparse matrix (COO/CSR/CSC), by duck typing on `tocoo`: read
    // its one row's column indices and weights as stored — no densifying (a
    // hashed vocabulary is 2^31 wide) and no epsilon filter (core keeps any
    // non-zero weight, as the dict path does).
    let has_tocoo = obj
        .getattr(py, "tocoo")
        .map(|attr| !attr.is_none(py))
        .unwrap_or(false);
    if has_tocoo {
        return scipy_sparse_vector(py, obj);
    }

    Err(PyValueError::new_err(
        "sparse_vector must be a dict[int, float] or a scipy sparse object with .toarray()",
    ))
}

/// The sparse vectors a point dict names, by index name.
///
/// - `"sparse_vector"`: one vector, as [`parse_sparse_vector`] takes it, for
///   the default index (`""`); or a dict of them by index name.
/// - `"sparse_vectors"`: a dict of them by index name, the form a read
///   returns. Its name wins where both give one.
///
/// `None` for a point that has neither key, or `None` under it.
pub fn parse_sparse_vectors_from_point(
    py: Python<'_>,
    point_dict: &HashMap<String, Py<PyAny>>,
) -> PyResult<Option<BTreeMap<String, SparseVector>>> {
    let given = |key: &str| point_dict.get(key).filter(|value| !value.is_none(py));
    let mut vectors = BTreeMap::new();
    if let Some(value) = given("sparse_vector") {
        add_one_or_named(py, value, &mut vectors)?;
    }
    if let Some(value) = given("sparse_vectors") {
        let named = value.extract(py).map_err(|_| {
            PyValueError::new_err("sparse_vectors must be a dict[str, dict[int, float]]")
        })?;
        add_named_sparse_vectors(py, named, &mut vectors)?;
    }
    Ok((!vectors.is_empty()).then_some(vectors))
}

/// Adds `value` to `vectors`: one vector for the default index, or each of a
/// dict of them by index name.
fn add_one_or_named(
    py: Python<'_>,
    value: &Py<PyAny>,
    vectors: &mut BTreeMap<String, SparseVector>,
) -> PyResult<()> {
    match value.extract::<HashMap<String, Py<PyAny>>>(py) {
        Ok(named) if !named.is_empty() => add_named_sparse_vectors(py, named, vectors),
        _ => {
            vectors.insert(String::new(), parse_sparse_vector(py, value)?);
            Ok(())
        }
    }
}

/// Adds each vector of `named` to `vectors`, under its index name.
fn add_named_sparse_vectors(
    py: Python<'_>,
    named: HashMap<String, Py<PyAny>>,
    vectors: &mut BTreeMap<String, SparseVector>,
) -> PyResult<()> {
    for (name, value) in named {
        vectors.insert(name, parse_sparse_vector(py, &value)?);
    }
    Ok(())
}

/// Sets the `sparse_vectors` of `dict` when `point` stores some: a dict of
/// `dict[int, float]` by index name, the form
/// [`parse_sparse_vectors_from_point`] reads back.
fn set_sparse_vectors(py: Python<'_>, dict: &Bound<'_, PyDict>, point: &Point) -> PyResult<()> {
    let Some(vectors) = &point.sparse_vectors else {
        return Ok(());
    };
    let named = PyDict::new(py);
    for (name, vector) in vectors {
        let weights = PyDict::new(py);
        for (term, weight) in vector.indices.iter().zip(&vector.values) {
            weights.set_item(term, weight)?;
        }
        named.set_item(name, weights)?;
    }
    dict.set_item(PyString::intern(py, "sparse_vectors"), named)
}

// ---------------------------------------------------------------------------
// Point dict parsing helpers (DRY-02, DRY-03, FOWL-04)
// ---------------------------------------------------------------------------

/// Convert a Python `dict[str, Any]` to a `serde_json::Value::Object`.
///
/// Shared helper used by both `upsert_bulk_numpy`'s payload loop and
/// `parse_payload` to avoid duplicating the dict-to-JSON conversion.
pub fn dict_to_json_map(
    py: Python<'_>,
    dict: &HashMap<String, Py<PyAny>>,
) -> PyResult<serde_json::Value> {
    let json_map: serde_json::Map<String, serde_json::Value> = dict
        .iter()
        // The dict is the payload's first level, as core counts it.
        .map(|(k, v)| python_to_json_within(py, v, 1).map(|jv| (k.clone(), jv)))
        .collect::<PyResult<_>>()?;
    Ok(serde_json::Value::Object(json_map))
}

/// Extract the `"id"` field from a point dict as `u64`.
///
/// `index` is the zero-based position of this point in the batch. When provided
/// (i.e., the caller is iterating a list), it is embedded in the error message so
/// the user can locate the offending item: "Point at index 4237 missing 'id' field".
pub fn extract_point_id(
    py: Python<'_>,
    dict: &HashMap<String, Py<PyAny>>,
    index: usize,
) -> PyResult<u64> {
    dict.get("id")
        .ok_or_else(|| PyValueError::new_err(format!("Point at index {index} missing 'id' field")))?
        .extract(py)
}

/// Extract the `"vector"` field from a point dict as `Vec<f32>`: empty when
/// the point carries none (no key, or `None`). Core decides what a point
/// without a vector is: refused on a vector collection (`VELES-016`,
/// `ValueError`), a payload row of a metadata collection, a graph node
/// without an embedding.
pub fn extract_point_vector(
    py: Python<'_>,
    dict: &HashMap<String, Py<PyAny>>,
) -> PyResult<Vec<f32>> {
    match dict.get("vector") {
        Some(obj) if !obj.is_none(py) => extract_vector(py, obj),
        _ => Ok(Vec::new()),
    }
}

/// Parse a list of point dicts into core `Point` values.
///
/// Each dict must contain an `"id"` (u64) key, with optional `"vector"`
/// (list/numpy; see [`extract_point_vector`]), `"payload"` (dict) and sparse
/// vectors ([`parse_sparse_vectors_from_point`]). Every write that takes
/// point dicts reads them here: core says what its kind of collection
/// refuses.
pub fn parse_point_dicts(
    py: Python<'_>,
    points: &[HashMap<String, Py<PyAny>>],
) -> PyResult<Vec<Point>> {
    let mut result = Vec::with_capacity(points.len());
    for (index, point_dict) in points.iter().enumerate() {
        let id = extract_point_id(py, point_dict, index)?;
        let vector = extract_point_vector(py, point_dict)?;
        let payload = parse_payload(py, point_dict.get("payload"))?;
        let sparse_vectors = parse_sparse_vectors_from_point(py, point_dict)?;
        result.push(Point::with_sparse(id, vector, payload, sparse_vectors));
    }
    Ok(result)
}

/// [`parse_point_dicts`] for a write of payload rows, where each dict must
/// have a payload.
pub fn parse_payload_dicts(
    py: Python<'_>,
    points: &[HashMap<String, Py<PyAny>>],
) -> PyResult<Vec<Point>> {
    let points = parse_point_dicts(py, points)?;
    match points.iter().position(|point| point.payload.is_none()) {
        None => Ok(points),
        Some(index) => Err(PyValueError::new_err(format!(
            "Point at index {index} must have 'payload' field (metadata-only collection)"
        ))),
    }
}

/// Parse an optional payload `Py<PyAny>` into a JSON value.
///
/// A `"payload": None` entry reads as no payload, like an absent key — the
/// shape `get()` returns for a point stored without one, so its output can be
/// upserted back.
pub fn parse_payload(
    py: Python<'_>,
    payload_obj: Option<&Py<PyAny>>,
) -> PyResult<Option<serde_json::Value>> {
    match payload_obj {
        Some(p) if !p.is_none(py) => {
            let dict: HashMap<String, Py<PyAny>> = p
                .extract(py)
                .map_err(|_| PyValueError::new_err("payload must be a dict[str, Any]"))?;
            Ok(Some(dict_to_json_map(py, &dict)?))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
#[path = "collection_helpers_tests.rs"]
mod tests;
