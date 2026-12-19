//! The page a walk of its own reads within the result ceiling.

use crate::config::SearchConfig;

/// A walk's page is what it wants, at most the ceiling and at least one
/// row: never a page the ceiling would refuse.
#[test]
fn a_page_within_the_ceiling_is_never_above_it_nor_empty() {
    let mut search = SearchConfig::default();
    for (ceiling, wanted, page) in [
        (1_000, 100, 100),
        (50, 100, 50),
        (50, 0, 1),
        (10_000, 1_024, 1_024),
    ] {
        search.max_results = ceiling;
        assert_eq!(
            search.page_within_ceiling(wanted),
            page,
            "{ceiling} {wanted}"
        );
    }
    assert_eq!(SearchConfig::MAX_RESULTS_BOUND, 10_000);
}
