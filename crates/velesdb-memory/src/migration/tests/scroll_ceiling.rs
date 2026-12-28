//! The memory's own walks stay within the database's `search.max_results`:
//! core refuses a scroll page above it, and a migration or an export is no
//! caller's request.

use super::*;

/// `dir` opened with a result ceiling of `max_results`.
fn database_with_ceiling(dir: &tempfile::TempDir, max_results: usize) -> velesdb_core::Database {
    let mut config = velesdb_core::config::VelesConfig::default();
    config.search.max_results = max_results;
    velesdb_core::Database::open_with_config(dir.path(), config).expect("open database")
}

#[test]
fn a_batch_above_the_ceiling_reads_pages_of_the_ceiling() {
    let (dir, _ttl_meta) = seeded();
    let db = database_with_ceiling(&dir, 3);

    let (page, cursor) = scroll_page(&db, "_semantic_memory", None, 1_000).expect("first page");
    assert_eq!(page.len(), 3, "a page holds what one read may return");
    assert!(cursor.is_some(), "and the walk goes on from it");

    let walked = enumerate_by_cursor(&db, "_semantic_memory", 1_000).expect("walk");
    let ids: Vec<u64> = walked.iter().map(|fact| fact.id).collect();
    let expected: Vec<u64> = (1..=SEEDED).chain(std::iter::once(100)).collect();
    assert_eq!(ids, expected, "every fact once, in id order");
}

#[test]
fn a_batch_below_the_ceiling_is_the_page() {
    let (dir, _ttl_meta) = seeded();
    let db = database_with_ceiling(&dir, 5);

    for (batch, rows) in [(2, 2), (5, 5), (0, 1)] {
        let (page, _) = scroll_page(&db, "_semantic_memory", None, batch).expect("page");
        assert_eq!(page.len(), rows, "batch {batch}");
    }
}
