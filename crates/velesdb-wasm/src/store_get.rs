//! Get operations for `VectorStore`.

use crate::StoreState;
use velesdb_core::api_types::serde_id::id_to_json;
use velesdb_core::sparse_index::DEFAULT_SPARSE_INDEX_NAME;
use wasm_bindgen::JsValue;

/// Gets the vector stored at `idx` — the inserted f32 values, in every
/// storage mode (as `velesdb-core` returns them).
pub fn get_vector_at_index(store: &StoreState, idx: usize) -> Vec<f32> {
    let start = idx * store.dimension;
    store.data[start..start + store.dimension].to_vec()
}

/// Gets a point by ID ([`point_json`]), or `null` when absent.
pub fn get_by_id(store: &StoreState, id: u64) -> Result<JsValue, JsValue> {
    match point_json(store, id) {
        Some(point) => {
            crate::js_value::to_js_value(&point).map_err(|e| JsValue::from_str(&e.to_string()))
        }
        None => Ok(JsValue::NULL),
    }
}

/// The point stored under `id` as `{id, vector, payload}`, the id its exact
/// decimal string as REST sends it, with `sparse_vectors` when it stores one:
/// the store has the default index only. `None` when the store has no such
/// point.
pub(crate) fn point_json(store: &StoreState, id: u64) -> Option<serde_json::Value> {
    let idx = store.ids.iter().position(|&x| x == id)?;
    let mut point = serde_json::json!({
        "id": id_to_json(id),
        "vector": get_vector_at_index(store, idx),
        "payload": store.payloads[idx]
    });
    let index = store.sparse_index.as_ref();
    if let Some(sparse) = index.and_then(|index| index.vector_of(id)) {
        point["sparse_vectors"] = serde_json::json!({ DEFAULT_SPARSE_INDEX_NAME: sparse });
    }
    Some(point)
}
