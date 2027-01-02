//! Utility functions for Python-Rust type conversions.
//!
//! This module provides helper functions for converting between Python and Rust types,
//! particularly for JSON serialization and distance metric/storage mode parsing.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};
use pyo3::IntoPyObjectExt;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use velesdb_core::{DistanceMetric, StorageMode, MAX_JSON_NESTING};

/// Extract an optional typed value for `key` from `dict`, returning `None` when
/// the key is absent or holds Python `None` — so `{}`, a missing key, and an
/// explicit `None` all read as "unset". Shared by every binding that takes an
/// options dict (collection config, `recall_fused` fusion options).
///
/// # Errors
///
/// Propagates any error from extracting the value as `T` (e.g. a wrong type).
pub fn opt_field<'py, T: FromPyObjectOwned<'py>>(
    dict: &Bound<'py, PyDict>,
    key: &str,
) -> PyResult<Option<T>> {
    match dict.get_item(key)? {
        Some(v) if !v.is_none() => Ok(Some(v.extract().map_err(Into::into)?)),
        _ => Ok(None),
    }
}

/// Rejects vectors that contain non-finite values (NaN or Infinity).
///
/// NaN propagates silently through distance computations and corrupts
/// search results. Infinity corrupts distance calculations by producing
/// infinite or NaN distances. This check is applied to every vector
/// entering the engine from Python.
///
/// # Errors
///
/// Returns `PyValueError` when any component is NaN or Infinity.
#[inline]
pub fn reject_nan_vector(vector: &[f32]) -> PyResult<()> {
    if vector.iter().any(|v| !v.is_finite()) {
        return Err(PyValueError::new_err(
            "vector contains non-finite values (NaN or Infinity)",
        ));
    }
    Ok(())
}

/// Extracts a vector from a Py<PyAny>, supporting both Python lists and NumPy arrays.
///
/// After extraction the vector is validated: NaN values are rejected with a
/// `PyValueError`.
///
/// # Arguments
/// * `py` - Python GIL token
/// * `obj` - The Python object (list or numpy.ndarray)
///
/// # Returns
/// A `Vec<f32>` containing the validated vector data
///
/// # Errors
/// Returns an error if the object is neither a list nor a numpy array,
/// or if the extracted vector contains NaN values.
pub fn extract_vector(py: Python<'_>, obj: &Py<PyAny>) -> PyResult<Vec<f32>> {
    // Try numpy array first (most common in ML workflows). Read through the
    // array view, not `as_slice`: a column or strided slice (`m[:, 0]`) is
    // not contiguous, and `as_slice` refuses it with a TypeError.
    if let Ok(array) = obj.extract::<numpy::PyReadonlyArray1<f32>>(py) {
        let vec = array.as_array().to_vec();
        reject_nan_vector(&vec)?;
        return Ok(vec);
    }

    // Try numpy float64 array and convert
    if let Ok(array) = obj.extract::<numpy::PyReadonlyArray1<f64>>(py) {
        // Reason: intentional f64->f32 narrowing for numpy float64 arrays
        #[allow(clippy::cast_possible_truncation)]
        let vec: Vec<f32> = array.as_array().iter().map(|&x| x as f32).collect();
        reject_nan_vector(&vec)?;
        return Ok(vec);
    }

    // Fall back to Python list
    if let Ok(list) = obj.extract::<Vec<f32>>(py) {
        reject_nan_vector(&list)?;
        return Ok(list);
    }

    Err(PyValueError::new_err(
        "Vector must be a Python list or numpy array of floats",
    ))
}

/// Parse a distance metric string into a `DistanceMetric` enum.
///
/// Delegates to [`DistanceMetric::from_str`] to keep alias parsing in one place.
pub fn parse_metric(metric: &str) -> PyResult<DistanceMetric> {
    metric
        .parse::<DistanceMetric>()
        .map_err(PyValueError::new_err)
}

/// Parse a storage mode string into a `StorageMode` enum.
///
/// Delegates to [`StorageMode::from_str`] (single source of truth in `velesdb-core`).
pub fn parse_storage_mode(mode: &str) -> PyResult<StorageMode> {
    mode.parse::<StorageMode>().map_err(PyValueError::new_err)
}

/// Convert a Python object to a `serde_json::Value`.
///
/// Returns `Err` for unsupported Python types (datetime, UUID, bytes, custom objects)
/// instead of silently dropping them. A JSON array comes from a `list`, a
/// `tuple` or a numpy array only ([`is_json_array_source`]): any other
/// sequence — `bytes`, `bytearray`, `range` — is refused rather than stored
/// as a list of its items.
///
/// Lists and dicts nest at most [`MAX_JSON_NESTING`] deep, the depth
/// `serde_json` reads back, the outermost container counting as the first
/// level. The conversion recurses once per level, so without the bound a deeply
/// nested or self-containing list (`a = []; a.append(a)`) overflowed the
/// native stack and aborted the interpreter instead of raising.
///
/// # Errors
///
/// Returns `PyValueError` if the Python object type is not JSON-serializable,
/// or if it nests lists and dicts deeper than [`MAX_JSON_NESTING`].
pub fn python_to_json(py: Python<'_>, obj: &Py<PyAny>) -> PyResult<serde_json::Value> {
    python_to_json_within(py, obj, 0)
}

/// [`python_to_json`] for a value `enclosing` lists and dicts deep.
pub(crate) fn python_to_json_within(
    py: Python<'_>,
    obj: &Py<PyAny>,
    enclosing: usize,
) -> PyResult<serde_json::Value> {
    if let Ok(s) = obj.extract::<String>(py) {
        return Ok(serde_json::Value::String(s));
    }
    // Note: bool MUST be checked before i64 — Python bool is a subclass of int,
    // so extract::<i64>() succeeds on True/False, silently converting them to 1/0.
    if let Ok(b) = obj.extract::<bool>(py) {
        return Ok(serde_json::Value::Bool(b));
    }
    if let Ok(i) = obj.extract::<i64>(py) {
        return Ok(serde_json::Value::Number(i.into()));
    }
    // A Python int outside i64's range (up to u64::MAX) still round-trips
    // exactly as a JSON number — needed for u64 ids (e.g. the context
    // compiler's FNV-1a `stable_id`, which is uniform over u64 and so
    // exceeds i64::MAX roughly half the time). Falling through to f64 here
    // would silently truncate precision instead of erroring or round-tripping.
    if let Ok(u) = obj.extract::<u64>(py) {
        return Ok(serde_json::Value::Number(u.into()));
    }
    // Any remaining Python int is outside [i64::MIN, u64::MAX] (unbounded
    // precision on the Python side). Reject it explicitly: letting it fall
    // through to the f64 branch below would silently round it — exactly the
    // lossy degradation the u64 branch above exists to prevent.
    if obj.bind(py).is_instance_of::<pyo3::types::PyInt>() {
        return Err(PyValueError::new_err(format!(
            "Integer out of the supported range [{}, {}] (i64::MIN to u64::MAX); \
             larger values would silently lose precision",
            i64::MIN,
            u64::MAX
        )));
    }
    if let Ok(f) = obj.extract::<f64>(py) {
        return serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| {
                PyValueError::new_err("Float value is not JSON-serializable (NaN/Inf)")
            });
    }
    if obj.is_none(py) {
        return Ok(serde_json::Value::Null);
    }
    if is_json_array_source(obj.bind(py)) {
        let list = obj.extract::<Vec<Py<PyAny>>>(py)?;
        let depth = container_depth(enclosing)?;
        let arr: Vec<serde_json::Value> = list
            .iter()
            .map(|item| python_to_json_within(py, item, depth))
            .collect::<PyResult<_>>()?;
        return Ok(serde_json::Value::Array(arr));
    }
    if let Ok(dict) = obj.extract::<HashMap<String, Py<PyAny>>>(py) {
        let depth = container_depth(enclosing)?;
        let map: serde_json::Map<String, serde_json::Value> = dict
            .into_iter()
            .map(|(k, v)| python_to_json_within(py, &v, depth).map(|jv| (k, jv)))
            .collect::<PyResult<_>>()?;
        return Ok(serde_json::Value::Object(map));
    }
    let type_name = obj
        .bind(py)
        .get_type()
        .name()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    Err(PyValueError::new_err(format!(
        "Unsupported payload type '{type_name}'. Supported: str, int, float, bool, None, \
         list, tuple, numpy array, dict"
    )))
}

/// Whether `obj` converts to a JSON array: a `list`, a `tuple`, or a numpy
/// array (VelesQL vector parameters are documented to take one, read through
/// the sequence protocol as nested lists).
fn is_json_array_source(obj: &Bound<'_, PyAny>) -> bool {
    obj.is_instance_of::<PyList>()
        || obj.is_instance_of::<PyTuple>()
        || obj.is_instance_of::<numpy::PyUntypedArray>()
}

/// The depth of a list or dict inside `enclosing` containers, refused past
/// [`MAX_JSON_NESTING`].
fn container_depth(enclosing: usize) -> PyResult<usize> {
    let depth = enclosing + 1;
    if depth > MAX_JSON_NESTING {
        return Err(PyValueError::new_err(format!(
            "Value nests lists and dicts deeper than {MAX_JSON_NESTING} levels, \
             the most JSON can read back"
        )));
    }
    Ok(depth)
}

/// Convert a `serde_json::Value` to a Python object.
///
/// Builds `PyDict`/`PyList` directly instead of going through `HashMap`/`Vec`
/// intermediaries to avoid unnecessary allocations.
///
/// # Errors
///
/// Propagates any Python error raised while building a value, so a failed
/// conversion raises instead of coming back as a silently missing key.
pub fn json_to_python(py: Python<'_>, value: &serde_json::Value) -> PyResult<Py<PyAny>> {
    match value {
        serde_json::Value::Null => Ok(py.None()),
        serde_json::Value::Bool(b) => (*b).into_py_any(py),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.into_py_any(py)
            } else if let Some(u) = n.as_u64() {
                // A u64 that does not fit i64 (e.g. a `stable_id` above
                // i64::MAX) — convert directly instead of falling through to
                // f64, which would silently lose precision.
                u.into_py_any(py)
            } else if let Some(f) = n.as_f64() {
                f.into_py_any(py)
            } else {
                Ok(py.None())
            }
        }
        serde_json::Value::String(s) => s.as_str().into_py_any(py),
        serde_json::Value::Array(arr) => {
            let items = arr
                .iter()
                .map(|v| json_to_python(py, v))
                .collect::<PyResult<Vec<_>>>()?;
            Ok(PyList::new(py, items)?.into_any().unbind())
        }
        serde_json::Value::Object(map) => {
            let dict = PyDict::new(py);
            for (k, v) in map {
                dict.set_item(k.as_str(), json_to_python(py, v)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

#[cfg(test)]
#[path = "utils_tests.rs"]
mod tests;

/// The time `timeout_ms` from now, none for a budget too long to end.
pub fn deadline_in(timeout_ms: Option<u64>) -> Option<Instant> {
    Instant::now().checked_add(Duration::from_millis(timeout_ms?))
}
