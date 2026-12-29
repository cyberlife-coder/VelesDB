use super::super::{MatchSources, RowOrder, StartNodes};
use super::*;

fn scored(node_id: u64, score: Option<f32>) -> MatchResult {
    let mut result = MatchResult::new(node_id, 0, Vec::new());
    result.score = score;
    result
}

/// A NaN score ranks after every number in both directions, whatever its
/// sign.
#[test]
fn sort_by_score_ranks_nan_after_every_number() {
    for nan in [f32::NAN, -f32::NAN] {
        for higher_is_better in [true, false] {
            let mut results = vec![
                scored(1, Some(nan)),
                scored(2, Some(0.5)),
                scored(3, Some(0.7)),
            ];
            Collection::sort_by_score(&mut results, higher_is_better);
            let ids: Vec<u64> = results.iter().map(|r| r.node_id).collect();
            let expected = if higher_is_better {
                [3, 2, 1]
            } else {
                [2, 3, 1]
            };
            assert_eq!(
                ids,
                expected,
                "nan sign {}, higher_is_better {higher_is_better}",
                nan.is_sign_negative()
            );
        }
    }
}

/// A MATCH row a `similarity()` scored carries that score as its
/// `vector_score` component; a row ranked by depth carries no breakdown.
#[cfg(feature = "persistence")]
#[test]
fn match_rows_tag_their_similarity_as_the_vector_score() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let col = Collection::create(
        dir.path().to_path_buf(),
        2,
        crate::distance::DistanceMetric::Cosine,
    )
    .expect("test: create");
    col.upsert(vec![
        crate::Point::new(1, vec![1.0, 0.0], None),
        crate::Point::new(2, vec![0.0, 1.0], None),
    ])
    .expect("test: upsert");

    let clause = crate::velesql::Parser::parse("MATCH (n) RETURN n")
        .expect("test: parse")
        .match_clause
        .expect("test: a MATCH");
    let call = MatchCall {
        clause: &clause,
        params: &HashMap::new(),
        ctx: None,
        sources: &MatchSources::default(),
    };
    let rows = col
        .walk_then(&call, StartNodes::Scan, RowOrder::Clause, |_, guards| {
            let rows = vec![scored(1, Some(0.75)), scored(2, None)];
            Collection::hydrate_match_rows(rows, None, guards)
        })
        .expect("test: convert");
    assert!((rows[0].score - 0.75).abs() < f32::EPSILON);
    assert_eq!(
        rows[0].component_scores.as_deref(),
        Some(&[("vector_score", 0.75_f32)][..])
    );
    assert!(
        (rows[1].score - 1.0).abs() < f32::EPSILON,
        "depth 0 ranks as 1 / (0 + 1)"
    );
    assert!(rows[1].component_scores.is_none());
}
