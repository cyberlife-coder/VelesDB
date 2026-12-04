use super::{WindowOrderBy, WindowOrderKey};
use serde::Serialize;
use serde_json::json;

#[derive(Serialize)]
struct Legacy<'a> {
    column: &'a str,
    descending: bool,
}

#[test]
fn historical_window_order_fixtures_keep_their_interpretation() {
    for name in [
        "similarity",
        "similarity()",
        "\0similarity",
        "\0\0similarity",
        "\0other",
        "",
        "路径",
    ] {
        for descending in [false, true] {
            let item = Legacy {
                column: name,
                descending,
            };
            let old_json = serde_json::to_value(&item).unwrap();
            let from_json: WindowOrderBy = serde_json::from_value(old_json).unwrap();
            let bytes = postcard::to_allocvec(&item).unwrap();
            let from_bytes: WindowOrderBy = postcard::from_bytes(&bytes).unwrap();
            let key = if name == "similarity" {
                WindowOrderKey::Similarity
            } else {
                WindowOrderKey::Field(name.into())
            };
            assert_eq!(from_json, WindowOrderBy { key, descending });
            assert_eq!(from_bytes, from_json);
            assert_eq!(postcard::to_allocvec(&from_bytes).unwrap(), bytes);
        }
    }
}

#[test]
fn typed_window_order_keys_roundtrip_together_in_a_partition() {
    for descending in [false, true] {
        let keys = [
            WindowOrderKey::Similarity,
            WindowOrderKey::Field("similarity".into()),
            WindowOrderKey::Field("similarity()".into()),
            WindowOrderKey::Field("\0similarity".into()),
        ]
        .map(|key| WindowOrderBy { key, descending });
        let saved = serde_json::to_value(&keys).unwrap();
        assert_eq!(
            saved[0],
            json!({"key": "similarity", "descending": descending})
        );
        assert_eq!(
            saved[1],
            json!({"key": {"field":"similarity"}, "descending":descending})
        );
        let json_rows: [WindowOrderBy; 4] = serde_json::from_value(saved).unwrap();
        assert_eq!(json_rows, keys);
        let bytes = postcard::to_allocvec(&keys).unwrap();
        let binary_rows: [WindowOrderBy; 4] = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(binary_rows, keys);
        let mut literal = b"\x0asimilarity".to_vec();
        literal.push(2 + u8::from(descending));
        assert_eq!(postcard::to_allocvec(&keys[1]).unwrap(), literal);
    }
}

#[test]
fn window_order_refuses_conflicting_keys_and_unknown_binary_tags() {
    let both = json!({"key":"similarity", "column":"other", "descending":false});
    assert!(serde_json::from_value::<WindowOrderBy>(both).is_err());
    assert!(postcard::from_bytes::<WindowOrderBy>(b"\x01x\x04").is_err());
}

#[test]
fn legacy_window_function_preserves_its_partition_keys_and_trailing_alias() {
    use crate::velesql::WindowFunction;
    let old = json!({
        "function_type": "Rank",
        "over_clause": {"partition_by": ["k"], "order_by": [
            {"column": "similarity", "descending": true},
            {"column": "\0similarity", "descending": false}
        ]},
        "alias": "r"
    });
    let binary = b"\x01\x01\x01k\x02\x0asimilarity\x01\x0b\0similarity\0\x01\x01r";
    let from_json: WindowFunction = serde_json::from_value(old).unwrap();
    let from_binary: WindowFunction = postcard::from_bytes(binary).unwrap();
    assert_eq!(from_binary, from_json);
    assert_eq!(postcard::to_allocvec(&from_binary).unwrap(), binary);
    let order = &from_binary.over_clause.order_by;
    assert_eq!(order[0].key, WindowOrderKey::Similarity);
    assert_eq!(order[1].key, WindowOrderKey::Field("\0similarity".into()));
    assert_eq!(from_binary.alias.as_deref(), Some("r"));
}
