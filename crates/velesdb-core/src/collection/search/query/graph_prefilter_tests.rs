//! The bitmap branch of the graph-anchored `NEAR` search runs at the
//! collection's configured `[search]` quality (#2430), not at a hard-coded
//! `Balanced`.
//!
//! The branch only runs above `ANCHORED_EXACT_SCORE_MAX` anchors through
//! `search_near_with_anchor_ids`, so these tests read the indexed anchors directly
//! ([`read_anchors`]) instead of building a graph of that size.
//!
//! An answer of the index holding `K` anchors settles the read, so the branch
//! returns it as it is, and `ef_search` shows in which anchors it holds. A
//! shorter one settles nothing: the branch asks for more, and fills its page
//! whatever the beam (`collection/search/live.rs`).

#![cfg(all(test, feature = "persistence"))]

use std::collections::HashSet;

use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use crate::test_fixtures::fixtures::setup_collection;
use crate::SearchQuality;

const DIM: usize = 32;
const POINTS: u64 = 4_000;
/// One id in `ANCHOR_STRIDE` is an anchor.
const ANCHOR_STRIDE: u64 = 10;
/// A dense anchor set (one id in two): a narrow beam still fills `K` from
/// it, with other anchors than a wide one finds.
const DENSE_STRIDE: u64 = 2;
const K: usize = 10;
/// The smallest `ef_search` a `[search]` section accepts.
const LOW_EF: usize = 16;
const QUERIES: u64 = 16;

/// Deterministic pseudo-random coordinates: a fixture that changes between runs
/// would make a recall-sensitive assertion flap.
#[allow(clippy::cast_precision_loss)] // values below 10_000, exact in f32
fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 10_000) as f32 / 10_000.0
        })
        .collect()
}

fn fixture() -> (tempfile::TempDir, Collection, HashSet<u64>) {
    strided_fixture(ANCHOR_STRIDE)
}

/// The corpus, one id in `stride` an anchor.
fn strided_fixture(stride: u64) -> (tempfile::TempDir, Collection, HashSet<u64>) {
    let (dir, collection) = setup_collection(DIM);
    let points: Vec<Point> = (0..POINTS)
        .map(|id| Point::new(id, vector(id), None))
        .collect();
    collection.upsert(points).expect("test: upsert");
    let anchors = (0..POINTS).filter(|id| id.is_multiple_of(stride)).collect();
    (dir, collection, anchors)
}

fn queries() -> Vec<Vec<f32>> {
    (0..QUERIES).map(|i| vector(POINTS + 1 + i)).collect()
}

/// The ids the bitmap branch returns for `query`, best first.
fn read_anchors(collection: &Collection, query: &[f32], anchors: &HashSet<u64>) -> Vec<u64> {
    let read = collection
        .index_read(&crate::collection::search::query::QuerySearchOptions::default())
        .expect("test: index read");
    let bitmap = collection.bitmap_of_anchors(anchors.iter().copied(), None);
    let indexed = super::IndexedAnchors {
        holds: &|id| anchors.contains(&id),
        bitmap: bitmap.as_ref(),
    };
    let want = super::Nearest::rows(query, DistanceMetric::Cosine, K);
    let hits: Vec<crate::SearchResult> = collection
        .read_indexed_anchors(want, indexed, super::AnchorFilter::by_metadata(None), read)
        .expect("test: read the anchor bitmap");
    hits.iter().map(|hit| hit.point.id).collect()
}

/// What the bitmap branch returns for `query`, as a sorted id list.
fn anchored_ids(collection: &Collection, query: &[f32], anchors: &HashSet<u64>) -> Vec<u64> {
    let mut ids = read_anchors(collection, query, anchors);
    ids.sort_unstable();
    ids
}

/// What the index returns for the same bitmap at an explicit `quality`: the
/// answer the branch must give when `quality` is the one configured.
fn index_ids(
    collection: &Collection,
    query: &[f32],
    anchors: &HashSet<u64>,
    quality: SearchQuality,
) -> Vec<u64> {
    let bitmap: roaring::RoaringBitmap = anchors
        .iter()
        .map(|&id| u32::try_from(id).expect("test: ids fit in u32"))
        .collect();
    let results = collection
        .storage
        .index
        .search_with_quality_and_bitmap(query, K, quality, &bitmap)
        .expect("test: search_with_quality_and_bitmap");
    let mut ids: Vec<u64> = results.iter().map(|r| r.id).collect();
    ids.sort_unstable();
    ids
}

/// With `[search] ef_search` set, the bitmap branch reads the index at that
/// quality: a full answer of the index at it is the branch's answer. A
/// narrow beam over a sparse anchor set leaves fewer than `K` anchors, and
/// that short answer used to be the branch's too — 3 rows for `K = 10` with
/// 400 anchors to choose from; the read now asks again and scans exactly,
/// so it returns `K` anchors whatever the beam found. Over a dense anchor
/// set the narrow beam fills `K` with other anchors than `Balanced` finds:
/// the second control keeps the first assertion a pin, so a branch reading
/// a hard-coded `Balanced` fails it.
#[test]
fn test_anchor_bitmap_search_follows_the_configured_search_quality() {
    let (mut short, mut pinned) = (0, 0);
    for stride in [ANCHOR_STRIDE, DENSE_STRIDE] {
        let (_dir, collection, anchors) = strided_fixture(stride);
        let low = SearchQuality::Custom(LOW_EF);
        collection.set_runtime_search_quality(low);
        let read = collection
            .index_read(&crate::collection::search::query::QuerySearchOptions::default())
            .expect("test: index read");
        assert_eq!(read.quality(), low, "the configured [search] quality");
        for (qi, query) in queries().iter().enumerate() {
            let index = index_ids(&collection, query, &anchors, low);
            let branch = anchored_ids(&collection, query, &anchors);
            if index.len() < K {
                short += 1;
                assert_eq!(
                    branch.len(),
                    K,
                    "a short answer settled the read (query {qi})"
                );
                assert!(branch.iter().all(|id| anchors.contains(id)), "query {qi}");
                continue;
            }
            if index != index_ids(&collection, query, &anchors, SearchQuality::Balanced) {
                pinned += 1;
            }
            assert_eq!(
                branch, index,
                "a full answer at the configured quality (query {qi})"
            );
        }
    }
    assert!(
        short > 0,
        "CONTROL: ef_search={LOW_EF} must leave fewer than {K} anchors for at least one query, \
         or the short-answer assertion is vacuous"
    );
    assert!(
        pinned > 0,
        "CONTROL: ef_search={LOW_EF} must answer {K} anchors other than Balanced's for at least \
         one query, or a branch that ignores the configured quality passes"
    );
}

/// A collection whose `[search]` is untouched keeps answering at `Balanced`:
/// the default configuration resolves to it, so no existing caller sees a
/// different result.
#[test]
fn test_anchor_bitmap_search_defaults_to_balanced() {
    let (_dir, collection, anchors) = fixture();
    assert_eq!(
        collection.runtime_search_quality(),
        SearchQuality::Balanced,
        "CONTROL: a fresh collection must start on Balanced"
    );
    for (qi, query) in queries().iter().enumerate() {
        assert_eq!(
            anchored_ids(&collection, query, &anchors),
            index_ids(&collection, query, &anchors, SearchQuality::Balanced),
            "an unconfigured collection must answer exactly as Balanced does (query {qi})"
        );
    }
}

/// The bitmap branch restricts what the async index builder still holds to
/// the anchors too: points `upsert_bulk` wrote but the graph has not linked
/// yet are merged into every search, and none outside the anchor set may be
/// returned, however near the query they lie.
#[test]
fn test_anchor_bitmap_search_returns_no_pending_point_outside_its_anchors() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let collection = Collection::create_with_async_builder(
        dir.path().join("v2"),
        DIM,
        DistanceMetric::Cosine,
        crate::collection::streaming::AsyncIndexBuilderConfig {
            merge_threshold: 100_000,
            segment_count: None,
        },
    )
    .expect("test: create a V2 collection");
    let batch = |ids: std::ops::Range<u64>| -> Vec<Point> {
        ids.map(|id| Point::new(id, vector(id), None)).collect()
    };
    collection
        .upsert_bulk(&batch(0..300))
        .expect("test: linked upsert_bulk");
    collection
        .flush()
        .expect("test: flush links the first batch");
    collection
        .upsert_bulk(&batch(300..600))
        .expect("test: pending upsert_bulk");
    let anchors: HashSet<u64> = (0..300).collect();

    let hits = read_anchors(&collection, &vector(450), &anchors);
    let outside: Vec<u64> = hits
        .iter()
        .copied()
        .filter(|id| !anchors.contains(id))
        .collect();
    assert!(
        outside.is_empty(),
        "pending non-anchors returned: {outside:?}"
    );
    assert_eq!(hits.len(), K);
}

#[test]
fn the_read_an_ordered_scan_projects_is_the_one_a_near_makes() {
    let (_dir, col) = setup_collection(2);
    let points = (1..=32u16)
        .map(|id| {
            Point::new(
                u64::from(id),
                vec![1.0, f32::from(id)],
                Some(serde_json::json!({"slice": id % 4})),
            )
        })
        .collect::<Vec<_>>();
    col.upsert(points).expect("vectors");
    col.create_index("slice").expect("metadata bitmap");
    let sql = crate::velesql::Parser::parse("SELECT * FROM c WHERE slice = 0").expect("predicate");
    let cond = sql.select.where_clause.as_ref();
    let ids: Vec<_> = (1..=10_001).collect();
    let anchors = col.ordered_anchors(&ids, cond).expect("large anchor route");
    assert!(anchors.restricted);
    let q = [1.0, 1.0];
    let pairs = col
        .ordered_anchor_hits(
            &ids,
            &anchors,
            &q,
            3,
            DistanceMetric::Cosine,
            col.index_read(&crate::collection::search::query::QuerySearchOptions::default())
                .expect("test: index read"),
        )
        .expect("IDs and scores");
    let all = ids.into_iter().collect();
    let rows = col
        .search_near_with_anchor_ids(
            &q,
            &all,
            cond,
            3,
            &crate::collection::search::query::QuerySearchOptions::default(),
        )
        .expect("native hydrated rows");
    assert_eq!(pairs.len(), 3);
    assert!(pairs.iter().all(|r| r.id % 4 == 0));
    assert_eq!(
        pairs
            .iter()
            .map(|r| (r.id, r.score.to_bits()))
            .collect::<Vec<_>>(),
        rows.iter()
            .map(|r| (r.point.id, r.score.to_bits()))
            .collect::<Vec<_>>()
    );
}

/// The scores an ordered scan gives are those of the search it stands in for,
/// which is restricted when a bitmap holds every anchor it can return.
#[test]
fn an_ordered_scan_knows_whether_a_bitmap_restricts_its_anchors() {
    let (_dir, col) = setup_collection(2);
    let point = Point::new(4, vec![1.0, 1.0], Some(serde_json::json!({"slice": 0})));
    col.upsert([point]).expect("test: a row");
    let sql = "SELECT * FROM c WHERE slice = 0";
    let cond = crate::velesql::Parser::parse(sql).expect("test: predicate");
    let cond = cond.select.where_clause.as_ref();
    let fitting: Vec<u64> = (1..=10_001).collect();
    let mut wide = fitting.clone();
    wide.push(u64::from(u32::MAX) + 1);
    let restricted = |ids: &[u64]| {
        let anchors = col.ordered_anchors(ids, cond).expect("test: many anchors");
        anchors.restricted
    };

    assert!(restricted(&fitting));
    assert!(!restricted(&wide));

    col.create_index("slice").expect("test: index");
    assert!(restricted(&wide), "the index holds every row that matches");
}

/// Anchors scored exactly rank a score tie by ascending id: 300 rows over
/// three vectors, interleaved, come back vector by vector, each group in the
/// order of its ids, so every page of them is a window of that one order.
#[test]
fn exactly_scored_anchors_break_a_tie_by_ascending_id() {
    let (_dir, collection) = setup_collection(2);
    let vectors = [[1.0, 0.0], [0.6, 0.8], [0.0, 1.0]];
    let nearness = |id: u64| usize::try_from(id % 3).expect("test: below 3");
    collection
        .upsert((0..300).map(|id| Point::new(id, vectors[nearness(id)].to_vec(), None)))
        .expect("test: upsert");
    let anchors: HashSet<u64> = (0..300).collect();
    let mut expected: Vec<u64> = (0..300).collect();
    expected.sort_by_key(|&id| (nearness(id), id));

    let options = crate::collection::search::query::QuerySearchOptions::default();
    for limit in [7, 150, 300] {
        let ranked: Vec<u64> = collection
            .search_near_with_anchor_ids(&vectors[0], &anchors, None, limit, &options)
            .expect("test: anchored search")
            .iter()
            .map(|row| row.point.id)
            .collect();
        assert_eq!(ranked, expected[..limit]);
    }
}
