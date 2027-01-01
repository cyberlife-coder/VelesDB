use super::duration_secs;
use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::index::hnsw::HnswParams;
use crate::quantization::StorageMode;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Wrapper {
    #[serde(with = "duration_secs")]
    cooldown: Duration,
}

#[test]
fn config_serde_duration_roundtrip() {
    let original = Wrapper {
        cooldown: Duration::from_secs(3600),
    };

    let json = serde_json::to_string(&original).expect("serialize should succeed");
    // The on-disk form is a bare integer count of seconds, not a struct.
    assert_eq!(json, r#"{"cooldown":3600}"#);

    let restored: Wrapper = serde_json::from_str(&json).expect("deserialize should succeed");
    assert_eq!(restored, original);
    assert_eq!(restored.cooldown, Duration::from_secs(3600));
}

#[test]
fn config_serde_duration_drops_subsecond() {
    // Sub-second precision is intentionally dropped to whole seconds.
    let original = Wrapper {
        cooldown: Duration::from_millis(1500),
    };
    let json = serde_json::to_string(&original).expect("serialize should succeed");
    assert_eq!(json, r#"{"cooldown":1}"#);
}

/// Up to 8.x an `alpha` above 1.0 kept fewer links, and today keeps more: the one
/// such a collection was saved with is not read, whatever else is.
#[test]
fn an_alpha_saved_by_8_x_is_not_read() {
    let dir = tempfile::tempdir().expect("test: directory");
    let params = HnswParams::custom(20, 200, 1_000).with_alpha(2.0);
    let created = Collection::create_with_hnsw_params(
        dir.path().to_path_buf(),
        4,
        DistanceMetric::Cosine,
        StorageMode::Full,
        params,
    );
    drop(created.expect("test: created"));
    let reopened = || {
        let collection = Collection::open(dir.path().to_path_buf()).expect("test: opened");
        collection.config().hnsw_params
    };
    assert_eq!(reopened(), Some(params), "saved by this version");

    let file = dir.path().join("config.json");
    let saved = std::fs::read_to_string(&file).expect("test: read");
    let of_8_x = saved.replace("\"link_alpha\"", "\"alpha\"");
    assert_ne!(of_8_x, saved, "the key this version writes");
    std::fs::write(&file, of_8_x).expect("test: written");

    assert_eq!(reopened(), Some(params.with_alpha(1.0)), "saved by 8.x");
}
