//! [`AscendingIds`] reads every id once, in order, and sorts no further than
//! it is read.

use super::{AscendingIds, FIRST_RUN};

/// `0..count`, each once, in a scattered order.
fn scattered(count: u64) -> Vec<u64> {
    let mut ids: Vec<u64> = (0..count).collect();
    ids.sort_unstable_by_key(|id| id.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    ids
}

#[test]
fn every_id_is_read_once_in_ascending_order() {
    let first = u64::try_from(FIRST_RUN).expect("test: small");
    for count in [
        0,
        1,
        2,
        first - 1,
        first,
        first + 1,
        8 * first,
        8 * first + 1,
        20 * first,
    ] {
        let read: Vec<u64> = AscendingIds::new(scattered(count)).collect();
        assert!(
            read.iter().copied().eq(0..count),
            "{count} ids: {} read",
            read.len()
        );
    }
}

/// The ids of a page are read without sorting the rest: only the first run
/// is in order after it.
#[test]
fn a_page_sorts_its_run_alone() {
    let count = 50 * u64::try_from(FIRST_RUN).expect("test: small");
    let mut ids = AscendingIds::new(scattered(count));

    let page: Vec<u64> = ids.by_ref().take(FIRST_RUN).collect();

    assert!(page.iter().copied().eq(0..count / 50));
    assert_eq!(ids.sorted, FIRST_RUN);
    assert!(!ids.ids.is_sorted(), "CONTROL: the rest is not in order");
}
