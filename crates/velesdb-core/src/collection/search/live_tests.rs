//! Every vector read surface ranks live rows: an expired row nearest the
//! query takes no place among the `k`, on every variant, filtered or not,
//! batched or fused — and past the bound on asking the index again, the read
//! scans exactly.

use std::collections::HashSet;

use serde_json::json;

use super::{exact_scans, on_index_answered, Judged, Merged, Nearest, MAX_ASK};

/// The ids `ids` as the bitmap a restricted read is restricted to.
pub(super) fn members(ids: &[u64]) -> roaring::RoaringBitmap {
    ids.iter()
        .map(|&id| u32::try_from(id).expect("test: ids fit in u32"))
        .collect()
}
use crate::collection::search::query::QuerySearchOptions;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::point::{Point, SearchResult};
use crate::scored_result::ScoredResult;

fn ids(results: &[SearchResult]) -> Vec<u64> {
    results.iter().map(|r| r.point.id).collect()
}

pub(super) const QUERY: [f32; 2] = [1.0, 0.0];

/// The first live id: every id below it is expired.
pub(super) const LIVE: u64 = 10_000;

/// `expired` rows nearest `QUERY` — ids `1..=expired` — then `live` rows
/// farther away, ids from [`LIVE`], the nearer the lower; every row holds
/// `"k": 1` and `"content": "apple"`.
pub(super) fn crowded(dir: &std::path::Path, expired: u64, live: u64) -> Collection {
    let collection =
        Collection::create(dir.join("c"), 2, DistanceMetric::Cosine).expect("test: collection");
    let mut points: Vec<Point> = (1..=expired)
        .map(|id| {
            #[allow(clippy::cast_precision_loss)]
            let vector = vec![1.0, 0.0001 * id as f32];
            let payload = json!({"k": 1, "content": "apple", "_veles_expires_at": 1});
            Point::new(id, vector, Some(payload))
        })
        .collect();
    points.extend((0..live).map(|i| {
        #[allow(clippy::cast_precision_loss)]
        let vector = vec![1.0, 0.5 + 0.01 * i as f32];
        Point::new(LIVE + i, vector, Some(json!({"k": 1, "content": "apple"})))
    }));
    collection.upsert(points).expect("test: upsert");
    collection
}

fn k_is_one() -> Filter {
    Filter::new(Condition::eq("k", 1))
}

/// The `k` nearest live ids.
pub(super) fn nearest_live(k: u64) -> Vec<u64> {
    (LIVE..LIVE + k).collect()
}

/// 60 expired rows nearest the query: more than `k`, than a hybrid's dense
/// depth, than a filtered batch's `4k` and than a filter's oversampling —
/// every variant must ask the index again, with what it asked for.
const EXPIRED: u64 = 60;

/// 1 000 live rows: scanning them costs more than asking the index again
/// for the 60 expired rows and the `k` past them, so no variant scans.
const LIVE_PAST_THE_ASKS: u64 = 1_000;

#[test]
fn every_dense_variant_returns_the_k_nearest_live_rows() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), EXPIRED, LIVE_PAST_THE_ASKS);
    let options = |force_rerank| QuerySearchOptions {
        quality: Some(crate::SearchQuality::Balanced),
        force_rerank,
        ..QuerySearchOptions::default()
    };
    let scans = exact_scans();

    for (name, hits) in [
        ("search", collection.search(&QUERY, 3)),
        ("search_with_ef", collection.search_with_ef(&QUERY, 3, 16)),
        (
            "search_with_quality",
            collection.search_with_quality(&QUERY, 3, crate::SearchQuality::Fast),
        ),
        (
            "forced rerank",
            collection.search_with_opts(&QUERY, 3, &options(Some(true))),
        ),
        (
            "no rerank",
            collection.search_with_opts(&QUERY, 3, &options(Some(false))),
        ),
        (
            "search_with_filter",
            collection.search_with_filter(&QUERY, 3, &k_is_one()),
        ),
        (
            "filtered with quality",
            collection.search_with_filter_and_opts(&QUERY, 3, &k_is_one(), &options(None)),
        ),
        (
            "hybrid without a text hit",
            collection.hybrid_search(&QUERY, "zzzz", 3, None, None),
        ),
    ] {
        assert_eq!(ids(&hits.expect("test: search")), nearest_live(3), "{name}");
    }
    let only_ids: Vec<u64> = collection
        .search_ids(&QUERY, 3)
        .expect("test: search_ids")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(only_ids, nearest_live(3), "search_ids");
    assert_eq!(exact_scans(), scans, "asking the index again sufficed");
}

#[test]
fn every_batched_and_fused_variant_returns_live_rows() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), EXPIRED, 100);
    let queries: [&[f32]; 2] = [&QUERY, &QUERY];
    let rrf = || crate::fusion::FusionStrategy::RRF { k: 60 };

    let batch = collection
        .search_batch_parallel(&queries, 3)
        .expect("test: batch");
    let filtered = collection
        .search_batch_with_filters(&queries, 3, &[None, Some(k_is_one())])
        .expect("test: filtered batch");
    for hits in batch.iter().chain(&filtered) {
        assert_eq!(ids(hits), nearest_live(3));
    }
    let fused = collection
        .multi_query_search(&queries, 3, rrf(), None)
        .expect("test: multi query");
    let fused_filtered = collection
        .multi_query_search(&queries, 3, rrf(), Some(&k_is_one()))
        .expect("test: filtered multi query");
    assert_eq!(ids(&fused), nearest_live(3));
    assert_eq!(ids(&fused_filtered), nearest_live(3));
    let fused_ids: Vec<u64> = collection
        .multi_query_search_ids(&queries, 3, rrf())
        .expect("test: multi query ids")
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(fused_ids, nearest_live(3));
}

/// `NEAR … AND` a filter runs the filtered search: past the expired rows.
#[test]
fn a_near_query_with_a_filter_returns_live_rows() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), EXPIRED, 100);
    let query =
        crate::velesql::Parser::parse("SELECT * FROM c WHERE vector NEAR $v AND k = 1 LIMIT 3")
            .expect("test: parse");
    let params = std::collections::HashMap::from([("v".to_string(), json!(QUERY))]);

    let hits = collection
        .execute_query(&query, &params)
        .expect("test: query");

    assert_eq!(ids(&hits), nearest_live(3));
}

/// Expired rows crowding the index's answers past the bound make the read
/// scan every stored vector exactly, once: the exact nearest live rows,
/// filtered or not.
#[test]
fn past_the_bound_a_read_scans_exactly() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 150, 10);

    let scans = exact_scans();
    let hits = collection.search(&QUERY, 3).expect("test: search");
    assert_eq!(exact_scans(), scans + 1, "the read did not scan exactly");
    let filtered = collection
        .search_with_filter(&QUERY, 2, &k_is_one())
        .expect("test: filtered search");
    assert_eq!(
        exact_scans(),
        scans + 2,
        "the filtered read did not scan exactly"
    );

    assert_eq!(ids(&hits), nearest_live(3));
    assert_eq!(ids(&filtered), nearest_live(2));
    let scores: Vec<f32> = hits.iter().map(|r| r.score).collect();
    assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?}");
}

/// The next ask: the measured need, at least `k` deeper than the last ask,
/// never past `MAX_ASK` nor once it costs as much as the scan.
#[test]
fn the_next_ask_is_the_measured_need_until_the_scan_costs_less() {
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 5, 10);
    assert_eq!(want.next_ask(10, 0, 1_000), Some(15));
    assert_eq!(want.next_ask(10, 300, 1_000), Some(300));
    assert_eq!(want.next_ask(10, 499, 1_000), Some(499));
    assert_eq!(want.next_ask(10, 500, 1_000), None);
    assert_eq!(want.next_ask(10, MAX_ASK + 1, usize::MAX), None);
    assert_eq!(want.next_ask(MAX_ASK - 5, 0, usize::MAX), Some(MAX_ASK));
    assert_eq!(want.next_ask(MAX_ASK - 4, 0, usize::MAX), None);
}

/// What an answer measured sizes the next ask: the candidates judged, and
/// as many more per row still missing as it judged per row it accepted; an
/// answer accepting none rates the filter below one in what it judged.
#[test]
fn an_answer_measures_how_many_candidates_the_read_needs() {
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 5, 40);
    let judged = |accepted: usize, seen: usize| Judged {
        accepted: std::iter::repeat_n((0_u64, 0.0_f32), accepted).collect(),
        counted: accepted,
        seen,
        stored: seen,
    };
    assert_eq!(judged(1, 10).needed(&want), 10 + 4 * 10);
    assert_eq!(judged(2, 40).needed(&want), 40 + 3 * 20);
    assert_eq!(judged(0, 40).needed(&want), 40 + 5 * 41);
    assert_eq!(judged(5, 40).needed(&want), 40);
    assert_eq!(judged(1, 10).scan_cost(1_000), 1_000 + 1_000 * 2 / 11);
    assert_eq!(judged(10, 10).scan_cost(1_000), 2_000);
}

/// Every live row is returned when the collection holds fewer than `k`.
#[test]
fn a_read_for_more_than_the_live_rows_returns_them_all() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 30, 5);

    let hits = collection.search(&QUERY, 20).expect("test: search");

    let live: HashSet<u64> = nearest_live(5).into_iter().collect();
    assert_eq!(ids(&hits).into_iter().collect::<HashSet<_>>(), live);
}

/// A row the index answered for and a delete removed before the answer is
/// judged is dead: it takes no place among the `k`, the next live row does.
#[test]
fn a_row_deleted_after_the_index_answered_takes_no_place() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 0, 10);
    let writer = collection.clone();
    on_index_answered(move || writer.delete(&[LIVE]).expect("test: delete"));

    let hits = collection.search(&QUERY, 2).expect("test: search");

    assert_eq!(ids(&hits), [LIVE + 1, LIVE + 2]);
}

/// An index answering fewer candidates than it was asked for has not run
/// out: an HNSW graph that has seen overwrites answers short past its
/// tombstones. A read whose short answer holds only expired rows asks again
/// and, past the bound, scans exactly — it returned nothing before, the
/// short answer taken for every stored vector.
#[test]
fn a_short_answer_of_expired_rows_is_not_the_index_running_out() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), EXPIRED, 100);
    let want = Nearest::rows(&QUERY, DistanceMetric::Cosine, 3);
    let scans = exact_scans();

    let hits = collection
        .nearest_live_ids(&want, |_| {
            let expired = (1..=5).map(|id| ScoredResult::new(id, 1.0));
            Ok(Merged::indexed(expired.collect()))
        })
        .expect("test: read");

    let hits: Vec<u64> = hits.into_iter().map(|r| r.id).collect();
    assert_eq!(hits, nearest_live(3));
    assert_eq!(exact_scans(), scans + 1, "the read did not scan exactly");
}

/// An unrestricted read's short answer holding no dead candidate is no sign
/// the index ran out either: an HNSW walk can die in the tombstones of an
/// overwritten graph — which it filters itself, so they never reach the read
/// as dead candidates — and answer empty, or with a few far rows, while the
/// collection stores many live ones. Such an answer settled the read: it
/// returned nothing, or the wrong rows, while live rows matched. The read
/// asks again and, past the bound, scans exactly.
#[test]
fn a_short_answer_without_a_dead_candidate_is_not_the_index_running_out() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 0, 100);
    let want = Nearest::rows(&QUERY, DistanceMetric::Cosine, 10);
    let answers: [Vec<u64>; 2] = [Vec::new(), (LIVE + 50..LIVE + 53).collect()];

    for answer in answers {
        let (hits, asks, scans) = read_answering(&collection, &want, &answer);

        assert_eq!(hits, nearest_live(10), "answer {answer:?}");
        assert!(asks > 1, "the read did not ask again ({answer:?})");
        assert_eq!(scans, 1, "the read did not scan exactly ({answer:?})");
    }
}

/// A read of `want` whose index answers `answer` every time it is asked:
/// the ids it returns, how many times it asked, and how many exact scans it
/// ran.
fn read_answering(
    collection: &Collection,
    want: &Nearest<'_>,
    answer: &[u64],
) -> (Vec<u64>, u32, u32) {
    let scans = exact_scans();
    let asks = std::cell::Cell::new(0_u32);
    let hits = collection
        .nearest_live_ids(want, |_| {
            asks.set(asks.get() + 1);
            let rows = answer.iter().map(|&id| ScoredResult::new(id, 0.5));
            Ok(Merged::indexed(rows.collect()))
        })
        .expect("test: read");
    let hits = hits.into_iter().map(|r| r.id).collect();
    (hits, asks.get(), exact_scans() - scans)
}

/// [`crowded`] with no expired row and 100 live ones, every live row then
/// written again so the graph holds the tombstones of its first versions.
fn overwritten(dir: &std::path::Path) -> Collection {
    let collection = crowded(dir, 0, 100);
    let again: Vec<Point> = collection
        .get(&nearest_live(100))
        .expect("test: read")
        .into_iter()
        .flatten()
        .collect();
    collection.upsert(again).expect("test: overwrite");
    assert!(
        collection.storage.index.tombstone_count() > 0,
        "CONTROL: an overwrite must leave a tombstone in the graph"
    );
    collection
}

/// A restricted read whose answer holds every member of its set settles,
/// however short of `k`, even from a graph holding tombstones: it neither
/// asks again nor scans the collection for rows its set does not hold.
#[test]
fn a_restricted_answer_holding_every_member_settles_however_short() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = overwritten(dir.path());
    let members = nearest_live(3);
    let set = self::members(&members);
    let want = Nearest::rows(&QUERY, DistanceMetric::Cosine, 10).within(&set);

    let (hits, asks, scans) = read_answering(&collection, &want, &members);

    assert_eq!(hits, members);
    assert_eq!(asks, 1, "the read asked again");
    assert_eq!(scans, 0, "the read scanned exactly");
}

/// A restricted read's short answer settles nothing while its set holds more
/// stored vectors, on a graph holding tombstones or not: the walk may have
/// died among them, or never come near the members. The read asks again and,
/// past the bound — the set's members, not the collection's — scans exactly,
/// the members alone.
#[test]
fn a_restricted_short_answer_past_tombstones_asks_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = overwritten(dir.path());
    let set = members(&nearest_live(30));
    let want = Nearest::rows(&QUERY, DistanceMetric::Cosine, 10).within(&set);

    let (hits, asks, scans) = read_answering(&collection, &want, &[LIVE + 50, LIVE + 51]);

    assert_eq!(hits, nearest_live(10));
    assert_eq!(asks, 2, "the read did not ask again up to its set's bound");
    assert_eq!(scans, 1, "the read did not scan exactly");
}

/// A restricted read's short answer settles nothing while its set holds
/// more stored vectors, from a graph holding no tombstone too: a walk
/// restricted to a small set reaches only some of its members. It used to
/// settle as the index's own answer at its quality, and a selective
/// filter's `LIMIT 5` returned the 3 members the walk reached of 6
/// (`tests/filtered_near_recall.rs`). The read asks again and, past its
/// set's bound, scans exactly, as an unrestricted read does.
#[test]
fn a_restricted_short_answer_from_a_graph_without_tombstones_asks_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 0, 100);
    assert_eq!(
        collection.storage.index.tombstone_count(),
        0,
        "CONTROL: a graph written once holds no tombstone"
    );
    let answer = [LIVE + 50, LIVE + 51];
    let set = members(&nearest_live(100));
    for want in [
        Nearest::rows(&QUERY, DistanceMetric::Cosine, 10).within(&set),
        Nearest::rows(&QUERY, DistanceMetric::Cosine, 10),
    ] {
        let (hits, asks, scans) = read_answering(&collection, &want, &answer);
        assert_eq!(hits, nearest_live(10), "{want:?}");
        assert!(asks > 1, "the read did not ask again: {want:?}");
        assert_eq!(scans, 1, "the read did not scan exactly: {want:?}");
    }
}

/// The same whatever the graph holds and however short the answer: two
/// members far from the query, or none at all, from a graph written once and
/// from one full of tombstones. The scan reads the set's members alone.
#[test]
fn a_restricted_short_answer_asks_again_then_scans_its_members() {
    let nearest_members: Vec<u64> = (LIVE + 20..LIVE + 50).collect();
    let set = members(&nearest_members);
    let want = Nearest::rows(&QUERY, DistanceMetric::Cosine, 10).within(&set);
    let dirs = [(); 2].map(|()| tempfile::tempdir().expect("test: tempdir"));

    for collection in [crowded(dirs[0].path(), 0, 100), overwritten(dirs[1].path())] {
        for answer in [vec![LIVE + 45, LIVE + 46], Vec::new()] {
            let (hits, asks, scans) = read_answering(&collection, &want, &answer);

            assert_eq!(hits, nearest_members[..10], "answer {answer:?}");
            assert_eq!(asks, 2, "the read did not ask up to its set's bound");
            assert_eq!(scans, 1, "the read did not scan exactly");
        }
    }
}

/// An answer that holds every stored vector is the index running out: the
/// read returns the live rows among them, short of `k`, without asking
/// again.
#[test]
fn an_answer_holding_every_stored_vector_settles_the_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 3, 2);
    let scans = exact_scans();

    let hits = collection.search(&QUERY, 10).expect("test: search");

    let live: HashSet<u64> = nearest_live(2).into_iter().collect();
    assert_eq!(ids(&hits).into_iter().collect::<HashSet<_>>(), live);
    assert_eq!(exact_scans(), scans, "the read scanned exactly");
}

/// The read a reviewer ran: 100 durable rows, 6 000 expired rows nearer the
/// query, overwritten in rounds so the graph holds their tombstones. The
/// index's short answers hold only expired rows; the read still returns the
/// 10 nearest durable rows, on every surface.
#[test]
fn expired_rows_overwritten_in_the_graph_never_empty_a_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection =
        Collection::create(dir.path().join("o"), 4, DistanceMetric::Cosine).expect("test: c");
    #[allow(clippy::cast_precision_loss)]
    let durable = (1..=100_u64).map(|i| {
        Point::new(
            i,
            vec![1.0 - i as f32 / 200.0, 1.0, 0.0, 0.0],
            Some(json!({"k": 1})),
        )
    });
    collection.upsert(durable).expect("test: durable rows");
    let mut seed = 0x2545_f491_u64;
    let mut near = |id: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        #[allow(clippy::cast_precision_loss)]
        let jitter = (seed >> 40) as f32 / (1_u64 << 24) as f32;
        let payload = json!({"k": 1, "_veles_expires_at": 1});
        Point::new(id, vec![1.0, 0.01 * jitter, 0.0, 0.0], Some(payload))
    };
    let expired: Vec<Point> = (1_000..7_000).map(&mut near).collect();
    collection.upsert(expired).expect("test: expired rows");
    for round in 0..30_u64 {
        let from = 1_000 + (round * 500) % 6_000;
        let rewritten: Vec<Point> = (from..from + 500).map(&mut near).collect();
        collection.upsert(rewritten).expect("test: overwrite");
    }
    let query = [1.0, 0.0, 0.0, 0.0];
    let expected: Vec<u64> = (1..=10).collect();

    assert_eq!(
        ids(&collection.search(&query, 10).expect("test: search")),
        expected
    );
    let only_ids: Vec<u64> = collection
        .search_ids(&query, 10)
        .expect("test: search_ids")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(only_ids, expected);
    let select = crate::velesql::Parser::parse("SELECT * FROM o WHERE vector NEAR $v LIMIT 10")
        .expect("test: parse");
    let params = std::collections::HashMap::from([("v".to_string(), json!(query))]);
    let rows = collection
        .execute_query(&select, &params)
        .expect("test: query");
    assert_eq!(ids(&rows), expected);
}
