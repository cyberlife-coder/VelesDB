//! Mutation methods for Collection (upsert, delete, flush, stream_insert).

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use std::collections::HashMap;
use velesdb_core::{Point, QueryOperationKind};

use crate::collection_helpers::{
    core_err, core_err_with_collection, dict_to_json_map, extract_point_id, extract_point_vector,
    parse_payload, parse_point_dicts,
};
use crate::utils::reject_nan_vector;

use super::Collection;

/// Optional per-row Python payload dicts for a NumPy bulk upsert: `None` means
/// "no payloads", otherwise one `Option<dict>` per vector row.
type NumpyPayloadBatch = Option<Vec<Option<HashMap<String, Py<PyAny>>>>>;

#[pymethods]
impl Collection {
    /// Creates a secondary index on a payload field for faster filtered queries.
    ///
    /// Args:
    ///     field_name: Name of the payload field to index (e.g. "category")
    ///
    /// Example:
    ///     >>> collection.create_index("category")
    #[pyo3(signature = (field_name))]
    fn create_index(&self, py: Python<'_>, field_name: &str) -> PyResult<()> {
        let name = field_name.to_string();
        py.detach(|| self.inner.create_index(&name).map_err(core_err))
    }

    /// Insert or update vectors in the collection.
    #[pyo3(signature = (points))]
    fn upsert(&self, py: Python<'_>, points: Vec<HashMap<String, Py<PyAny>>>) -> PyResult<usize> {
        // Phase 1: Parse all Python dicts (GIL held)
        let core_points = parse_point_dicts(py, &points)?;
        let count = core_points.len();

        // Phase 2: Release GIL during core engine work; report DimensionMismatch with
        // the collection name so the error message includes full context.
        let name = self.name.clone();
        py.detach(|| {
            self.inner
                .upsert(core_points)
                .map_err(|e| core_err_with_collection(e, &name))
        })?;

        Ok(count)
    }

    /// Insert or update metadata-only points (no vectors). On a vector
    /// collection this replaces the payloads of stored points, and core
    /// refuses an id without a vector (`VELES-016`, `ValueError`) and a
    /// point carrying a non-empty `vector` (`VELES-014`, `ValueError`):
    /// `upsert` writes a vector.
    #[pyo3(signature = (points))]
    fn upsert_metadata(
        &self,
        py: Python<'_>,
        points: Vec<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<usize> {
        let mut core_points = Vec::with_capacity(points.len());

        for (index, point_dict) in points.iter().enumerate() {
            let id = extract_point_id(py, point_dict, index)?;
            let payload = parse_payload(py, point_dict.get("payload"))?.ok_or_else(|| {
                PyValueError::new_err(format!(
                    "Point at index {index} must have 'payload' field (metadata-only collection)"
                ))
            })?;
            // A `vector` is handed to core, which refuses it (`VELES-014`):
            // this write stores payloads only, and dropping the vector here
            // would store the payload without a word about it.
            let vector = extract_point_vector(py, point_dict)?;
            core_points.push(Point::new(id, vector, Some(payload)));
        }

        let count = core_points.len();
        py.detach(|| self.inner.upsert_metadata(core_points).map_err(core_err))?;

        Ok(count)
    }

    /// Bulk insert optimized for high-throughput import.
    #[pyo3(signature = (points))]
    fn upsert_bulk(
        &self,
        py: Python<'_>,
        points: Vec<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<usize> {
        let mut core_points = Vec::with_capacity(points.len());

        for (index, point_dict) in points.iter().enumerate() {
            let id = extract_point_id(py, point_dict, index)?;
            let vector = extract_point_vector(py, point_dict)?;
            let payload = parse_payload(py, point_dict.get("payload"))?;
            core_points.push(Point::new(id, vector, payload));
        }

        let name = self.name.clone();
        let inserted = py.detach(|| {
            self.inner
                .upsert_bulk(&core_points)
                .map_err(|e| core_err_with_collection(e, &name))
        })?;
        Ok(inserted)
    }

    /// Bulk insert from numpy arrays for maximum throughput.
    ///
    /// Uses a zero-copy path: the flat `f32` buffer from the numpy array is
    /// passed directly to the core engine, eliminating per-row `Vec<f32>`
    /// allocations. For 100K vectors at 768D this saves ~293 MB of copies.
    ///
    /// Performance ranking, slowest first, by the copies each makes (no recorded
    /// run measures their rates):
    ///     upsert (list of dicts)
    ///     upsert_bulk (list of dicts)
    ///     upsert_bulk_numpy        <-- this method
    ///
    /// Best practices:
    ///     - Pass float32 numpy arrays: a float64 array is accepted but converted
    ///       to float32 element by element first (a value past float32's range
    ///       becomes infinite and is refused like NaN).
    ///     - Use C-contiguous float32 arrays (the default; `np.ascontiguousarray()`
    ///       to fix): a non-contiguous one raises ValueError.
    ///     - Chunk batches into 5 000-row sub-batches when n > 50 000 to
    ///       keep peak RSS bounded.
    ///     - For payload-heavy data, prefer `upsert_bulk_from_json` (pre-
    ///       serialized payloads) over `upsert_bulk_numpy` with payload dicts.
    ///
    /// See `docs/guides/PYTHON_PERFORMANCE.md` (Section 1, "Choose the right
    /// insert method") for the full comparison table and memory profile.
    ///
    /// Args:
    ///     vectors: numpy.ndarray of shape (n, dimension), dtype float32
    ///         (C-contiguous) or float64
    ///     ids: numpy.ndarray of shape (n,), dtype uint64 (or list of int)
    ///     payloads: Optional list of payload dicts (same length as ids)
    ///
    /// Returns:
    ///     Number of inserted points
    ///
    /// Raises:
    ///     TypeError: If ``vectors`` is not a 2-D float32 or float64 array.
    ///     ValueError: If the lengths disagree, a float32 array is not
    ///         C-contiguous, or a value is NaN or infinite.
    ///
    /// Example:
    ///     >>> import numpy as np
    ///     >>> vectors = np.random.randn(1000, 384).astype(np.float32)
    ///     >>> ids = np.arange(1000, dtype=np.uint64)
    ///     >>> count = collection.upsert_bulk_numpy(vectors, ids)
    #[pyo3(signature = (vectors, ids, payloads=None))]
    fn upsert_bulk_numpy(
        &self,
        py: Python<'_>,
        vectors: &Bound<'_, PyAny>,
        ids: Vec<u64>,
        payloads: NumpyPayloadBatch,
    ) -> PyResult<usize> {
        let NumpyRows {
            flat: flat_owned,
            rows: n,
            dimension,
        } = numpy_rows(vectors)?;
        validate_numpy_lengths(n, &ids, &payloads)?;

        // Convert Python payload dicts to serde_json::Value (GIL required).
        let json_payloads = convert_payloads(py, &payloads)?;

        // Same finiteness gate as the dict-based paths (`extract_vector`): the raw
        // path must not store a NaN/Inf the other ingest paths reject.
        reject_nan_vector(&flat_owned)?;
        let payloads_ref = json_payloads.as_deref();

        let inserted = py.detach(|| {
            self.inner
                .upsert_bulk_from_raw(&flat_owned, &ids, dimension, payloads_ref)
                .map_err(core_err)
        })?;
        Ok(inserted)
    }

    /// Bulk insert with pre-serialized JSON payloads (fastest path for payload-heavy data).
    ///
    /// Accepts payloads as JSON strings instead of Python dicts, avoiding the
    /// expensive Python dict → Rust HashMap → serde_json conversion per row.
    /// Use `json.dumps(payload)` in Python before calling this method.
    ///
    /// Args:
    ///     vectors: numpy float32 array of shape (n, dimension)
    ///     ids: list of uint64 point IDs
    ///     json_payloads: list of JSON strings (one per point, or None to skip)
    ///
    /// Example:
    ///     >>> import json, numpy as np
    ///     >>> vectors = np.random.randn(1000, 384).astype(np.float32)
    ///     >>> ids = list(range(1000))
    ///     >>> payloads = [json.dumps({"category": "tech"}) for _ in range(1000)]
    ///     >>> count = collection.upsert_bulk_numpy_json(vectors, ids, payloads)
    #[pyo3(signature = (vectors, ids, json_payloads))]
    fn upsert_bulk_numpy_json(
        &self,
        py: Python<'_>,
        vectors: numpy::PyReadonlyArray2<f32>,
        ids: Vec<u64>,
        json_payloads: Vec<Option<String>>,
    ) -> PyResult<usize> {
        let array = vectors.as_array();
        let n = array.nrows();
        let dimension = array.ncols();

        if ids.len() != n {
            return Err(PyValueError::new_err(format!(
                "ids length ({}) must match vectors row count ({n})",
                ids.len()
            )));
        }
        if json_payloads.len() != n {
            return Err(PyValueError::new_err(format!(
                "json_payloads length ({}) must match vectors row count ({n})",
                json_payloads.len()
            )));
        }

        let flat = array
            .as_slice()
            .ok_or_else(|| PyValueError::new_err("numpy array must be C-contiguous"))?;

        // Parse JSON strings to serde_json::Value — surface errors instead of
        // silently dropping malformed payloads (Devin review fix).
        let parsed_payloads: Vec<Option<serde_json::Value>> = json_payloads
            .iter()
            .enumerate()
            .map(|(i, opt)| match opt {
                Some(s) => match serde_json::from_str(s) {
                    Ok(v) => Ok(Some(v)),
                    Err(e) => Err(PyValueError::new_err(format!(
                        "Invalid JSON payload at index {i}: {e}"
                    ))),
                },
                None => Ok(None),
            })
            .collect::<PyResult<Vec<_>>>()?;

        let flat_owned: Vec<f32> = flat.to_vec();
        // Same finiteness gate as the dict-based paths (`extract_vector`): the raw
        // path must not store a NaN/Inf the other ingest paths reject.
        reject_nan_vector(&flat_owned)?;
        let payload_vec: Vec<Option<serde_json::Value>> = parsed_payloads;

        let inserted = py.detach(|| {
            self.inner
                .upsert_bulk_from_raw(&flat_owned, &ids, dimension, Some(&payload_vec))
                .map_err(core_err)
        })?;
        Ok(inserted)
    }

    /// Get points by their IDs.
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///
    /// When the read gate returns a scope filter, out-of-scope points are
    /// masked to ``None`` (id-alignment with the input list is preserved).
    #[pyo3(signature = (ids))]
    fn get(&self, py: Python<'_>, ids: Vec<u64>) -> PyResult<Vec<Option<Py<PyAny>>>> {
        // Phase 2: Release GIL during gate + core retrieval. Point lookup is a
        // payload read, so it consults the read gate: deny fails closed, and a
        // scope filter masks non-matching (or payload-less) points to `None`
        // rather than leaking them — narrow-only, alignment preserved. With no
        // observer this is a single `Option` check (behavior unchanged).
        let (points, scope) = py.detach(|| -> PyResult<_> {
            let scope = self.authorize(QueryOperationKind::Select, None, None)?;
            Ok((self.read_points(&ids), scope))
        })?;

        // Phase 3: Convert to Python (GIL held)
        points
            .into_iter()
            .map(|opt_point| {
                opt_point
                    .filter(|p| match scope.as_ref() {
                        Some(s) => s.matches_point(p.id, p.payload.as_ref()),
                        None => true,
                    })
                    .map(|p| crate::collection_helpers::point_to_dict(py, &p))
                    .transpose()
            })
            .collect()
    }

    /// Delete points by their IDs.
    #[pyo3(signature = (ids))]
    fn delete(&self, py: Python<'_>, ids: Vec<u64>) -> PyResult<()> {
        py.detach(|| self.inner.delete(&ids).map_err(core_err))
    }

    /// Flush all pending changes to disk.
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| self.inner.flush().map_err(core_err))
    }

    /// Enables streaming ingestion on this collection.
    ///
    /// Must be called before `stream_insert`; otherwise stream inserts fail
    /// with "not configured". Mirrors the REST `/stream/enable` endpoint and
    /// the Tauri binding. Calling it again goes on under the new settings,
    /// and keeps the points that wait to be written.
    ///
    /// Args:
    ///     config: Optional `StreamingIngestConfig`. Defaults to the engine
    ///         defaults (buffer_size=10000, batch_size=128, flush_interval_ms=50).
    ///
    /// Example:
    ///     >>> collection.enable_streaming(StreamingIngestConfig(batch_size=256))
    ///     >>> collection.stream_insert([{"id": 1, "vector": [...]}])
    #[pyo3(signature = (config=None))]
    fn enable_streaming(&self, config: Option<crate::StreamingIngestConfig>) -> PyResult<()> {
        let core_config = config.map_or_else(velesdb_core::StreamingConfig::default, |c| {
            velesdb_core::StreamingConfig::new(c.buffer_size, c.batch_size, c.flush_interval_ms)
        });
        // Spawning the drain task needs an ambient runtime; enter the shared
        // streaming runtime so the task is scheduled on it and survives this call.
        let runtime = crate::streaming_runtime::stream_runtime()?;
        let _guard = runtime.enter();
        self.inner.enable_streaming(core_config).map_err(core_err)
    }

    /// Insert points via the streaming ingestion channel.
    ///
    /// Points are buffered and merged asynchronously into the HNSW index.
    /// This is faster than `upsert` for high-throughput workloads but offers
    /// eventual consistency (points appear in search after buffer merge).
    ///
    /// Args:
    ///     points: List of point dicts (same format as upsert).
    ///
    /// Returns:
    ///     Number of points successfully queued.
    ///
    /// Raises:
    ///     RuntimeError: If the streaming buffer is full or not configured.
    ///     CollectionDroppedError: If the collection was deleted since this
    ///         object was opened.
    ///
    /// Example:
    ///     >>> count = collection.stream_insert([
    ///     ...     {"id": 1, "vector": [...], "payload": {"key": "value"}}
    ///     ... ])
    #[pyo3(signature = (points))]
    fn stream_insert(
        &self,
        py: Python<'_>,
        points: Vec<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<usize> {
        // Phase 1: Parse all points while holding the GIL (required for Py<PyAny> access)
        let parsed = parse_point_dicts(py, &points)?;

        // Phase 2: Send entire batch in one call (single lock acquisition), GIL released
        // A point an upsert would refuse raises what that upsert raises.
        let queued = py.detach(|| {
            self.inner
                .validate_points_for_upsert(&parsed)
                .map_err(core_err)?;
            self.inner
                .stream_insert_batch(parsed)
                .map_err(|err| stream_insert_err(err, &self.name))
        })?;
        Ok(queued)
    }
}

/// A 2-D numpy array of vectors read into one owned row-major `f32` buffer,
/// so the GIL can be released while the engine writes it.
struct NumpyRows {
    flat: Vec<f32>,
    rows: usize,
    dimension: usize,
}

/// Reads `vectors`, a 2-D float32 or float64 numpy array, into [`NumpyRows`].
///
/// A float32 array is copied from its buffer, which must be C-contiguous; a
/// float64 array is narrowed element by element in row-major order, whatever
/// its layout. Anything else raises `TypeError`.
fn numpy_rows(vectors: &Bound<'_, PyAny>) -> PyResult<NumpyRows> {
    if let Ok(array) = vectors.extract::<numpy::PyReadonlyArray2<'_, f32>>() {
        let view = array.as_array();
        let flat = view
            .as_slice()
            .ok_or_else(|| PyValueError::new_err("numpy array must be C-contiguous"))?;
        return Ok(NumpyRows {
            flat: flat.to_vec(),
            rows: view.nrows(),
            dimension: view.ncols(),
        });
    }
    if let Ok(array) = vectors.extract::<numpy::PyReadonlyArray2<'_, f64>>() {
        let view = array.as_array();
        // Reason: the engine stores f32; narrowing float64 is the documented
        // conversion, as `extract_vector` does for one vector. A value past
        // f32's range becomes infinite, which the caller's finiteness gate refuses.
        #[allow(clippy::cast_possible_truncation)]
        let flat = view.iter().map(|&x| x as f32).collect();
        return Ok(NumpyRows {
            flat,
            rows: view.nrows(),
            dimension: view.ncols(),
        });
    }
    Err(PyTypeError::new_err(format!(
        "vectors must be a 2-D numpy array of float32 or float64, got {}",
        vectors.get_type().name()?
    )))
}

/// Validate that ids and optional payloads lengths match the vector row count.
fn validate_numpy_lengths(n: usize, ids: &[u64], payloads: &NumpyPayloadBatch) -> PyResult<()> {
    if ids.len() != n {
        return Err(PyValueError::new_err(format!(
            "ids length ({}) must match vectors row count ({n})",
            ids.len()
        )));
    }
    if let Some(ref p) = *payloads {
        if p.len() != n {
            return Err(PyValueError::new_err(format!(
                "payloads length ({}) must match vectors row count ({n})",
                p.len()
            )));
        }
    }
    Ok(())
}

/// Convert Python payload dicts to `serde_json::Value` objects.
///
/// Returns `None` if the input is `None` (no payloads). Each element is
/// `Some(json_map)` when a dict is present, or `None` for that index.
fn convert_payloads(
    py: Python<'_>,
    payloads: &NumpyPayloadBatch,
) -> PyResult<Option<Vec<Option<serde_json::Value>>>> {
    let Some(ref payload_list) = *payloads else {
        return Ok(None);
    };
    let mut result = Vec::with_capacity(payload_list.len());
    for opt_dict in payload_list {
        match opt_dict {
            Some(dict) => result.push(Some(dict_to_json_map(py, dict)?)),
            None => result.push(None),
        }
    }
    Ok(Some(result))
}

/// A full buffer, an unconfigured or a dead pipeline is a `RuntimeError`; a
/// point an upsert would refuse never gets here, `stream_insert` checks it
/// first and raises what that upsert raises. A collection dropped since
/// this object was opened raises `CollectionDroppedError`, as every other
/// write of it does.
fn stream_insert_err(err: velesdb_core::BackpressureError, collection: &str) -> PyErr {
    if matches!(err, velesdb_core::BackpressureError::CollectionDropped) {
        return core_err(velesdb_core::Error::CollectionDropped(
            collection.to_string(),
        ));
    }
    pyo3::exceptions::PyRuntimeError::new_err(format!("Stream insert failed: {err}"))
}
