use serde_json::json;

use super::*;

fn expiry(value: &serde_json::Value) -> Option<u64> {
    expiry_of(Some(&json!({ EXPIRES_AT_KEY: value })))
}

#[test]
fn any_number_is_an_expiry() {
    assert_eq!(expiry(&json!(1_700_000_000)), Some(1_700_000_000));
    assert_eq!(expiry(&json!(1_700_000_000.0)), Some(1_700_000_000));
    assert_eq!(expiry(&json!(1_700_000_000.25)), Some(1_700_000_001));
    assert_eq!(expiry(&json!(-5)), Some(0));
    assert_eq!(expiry(&json!(-5.5)), Some(0));
    assert_eq!(expiry(&json!(1e300)), Some(u64::MAX));
    assert_eq!(expiry(&json!(u64::MAX)), Some(u64::MAX));
}

#[test]
fn what_is_no_number_is_no_expiry() {
    for value in [json!("1"), json!(null), json!(true), json!([1]), json!({})] {
        assert_eq!(expiry(&value), None, "{value}");
    }
    assert_eq!(expiry_of(None), None);
    assert_eq!(expiry_of(Some(&json!({ "expires_at": 1 }))), None);
}

#[test]
fn a_row_is_expired_from_its_instant_on() {
    let payload = json!({ EXPIRES_AT_KEY: 100.5 });
    assert!(!is_expired(Some(&payload), 100));
    assert!(is_expired(Some(&payload), 101));
    let payload = json!({ EXPIRES_AT_KEY: 100 });
    assert!(!is_expired(Some(&payload), 99));
    assert!(is_expired(Some(&payload), 100));
}

#[test]
fn an_expiry_that_is_no_number_is_refused() {
    for value in [json!("1700000000"), json!(true), json!([1]), json!({})] {
        let refused = check_expiry(7, &json!({ EXPIRES_AT_KEY: value.clone() }));
        let refused = refused.expect_err("test: no number");
        assert!(
            refused.to_string().contains("point 7"),
            "{value}: {refused}"
        );
    }
    for payload in [
        json!({}),
        json!({ EXPIRES_AT_KEY: null }),
        json!({ EXPIRES_AT_KEY: 1.5 }),
        json!("no object"),
    ] {
        check_expiry(7, &payload).expect("test: a number, or none");
    }
}
