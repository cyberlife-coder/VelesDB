//! The count of pairs an upsert entry of a sparse WAL declares, a `u32`:
//! a vector with more is refused by name, never cut short.

use super::upsert_nnz;

#[test]
fn a_count_of_pairs_a_u32_holds_is_taken() {
    assert_eq!(upsert_nnz(0).expect("empty"), 0);
    assert_eq!(upsert_nnz(3).expect("three"), 3);
    assert_eq!(
        upsert_nnz(u32::MAX as usize).expect("the largest"),
        u32::MAX
    );
}

/// Cast, the count past `u32::MAX` wrapped: `u32::MAX + 1` pairs were
/// declared as none, and the entry's pairs read as the next entries.
#[cfg(target_pointer_width = "64")]
#[test]
fn a_count_of_pairs_past_u32_is_refused_by_name() {
    let past = u32::MAX as usize + 1;
    let refused = upsert_nnz(past).expect_err("no u32 holds it");
    let message = refused.to_string();
    assert!(message.contains("WAL entry too large"), "{message}");
    assert!(
        message.contains(&past.to_string()),
        "names the count: {message}"
    );
}
