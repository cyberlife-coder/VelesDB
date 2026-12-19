//! The page a walk of its own reads within the result ceiling, and the
//! page of a scroll that names no size.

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

/// A scroll that names no size pages within the ceiling; one that names
/// a size asks for it, refused downstream when above the ceiling.
#[test]
fn a_scroll_without_a_size_pages_within_the_ceiling() {
    let mut search = SearchConfig::default();
    assert_eq!(
        search.scroll_batch_size(None),
        SearchConfig::DEFAULT_SCROLL_BATCH
    );
    search.max_results = 50;
    assert_eq!(search.scroll_batch_size(None), 50);
    assert_eq!(search.scroll_batch_size(Some(80)), 80);
    assert_eq!(search.scroll_batch_size(Some(0)), 0);
}
