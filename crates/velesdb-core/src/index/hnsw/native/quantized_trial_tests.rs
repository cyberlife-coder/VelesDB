//! How wide the trials say a search by codes must be.

use super::super::distance::CachedSimdDistance;
use super::super::graph::NativeHnsw;
use super::super::quantized_fit::tests::{filled, rows_within, tight_groups, Backend, DIMENSION};
use super::super::quantized_precision::TraversalCodec;
#[cfg(feature = "persistence")]
use super::super::rabitq_precision::RaBitQCodec;
use super::super::sq8_precision::Sq8Codec;
use super::{LeastWidths, TRIAL_WIDTH};
use crate::distance::DistanceMetric;

/// A page between those tried asks for a width between theirs, a longer one for as many
/// times its length as the longest.
#[test]
fn a_page_asks_for_a_width_in_proportion() {
    let least = LeastWidths::untried();
    assert_eq!(least.of(1_000), 0);
    least.settle(&[[20, 99]]);
    for (page, width) in [(1, 20), (10, 20), (30, 59), (50, 99), (100, 198)] {
        assert_eq!(least.of(page), width, "{page}");
    }
    least.settle(&[[20, usize::MAX]]);
    assert_eq!(least.of(10), 20);
    for page in [11, 50, 1_000] {
        assert!(least.of(page) > 1_000_000, "{page}");
    }
}

/// One trial in three may end in doubt at the width kept.
#[test]
fn the_width_settles_two_trials_in_three() {
    let least = LeastWidths::untried();
    least.settle(&[1, 6, 2, 5, 3, 4].map(|width| [width, 10 * width]));
    assert_eq!((least.of(10), least.of(50)), (4, 40));
}

/// The widths for pages of 10 and of 50 on a graph of `rows`.
fn widths_for<C: TraversalCodec>(rows: &[Vec<f32>]) -> (usize, usize) {
    let graph = filled::<C>(DistanceMetric::Euclidean, rows);
    // Too few rows for the codes to serve: they have not been tried.
    assert_eq!(graph.least_widths.of(10), 0);
    graph.try_codes();
    (graph.least_widths.of(10), graph.least_widths.of(50))
}

/// One row in `one_in` is of two tight groups, the others are even.
fn partly_tight(one_in: usize) -> Vec<Vec<f32>> {
    let mut rows = rows_within(&[1.0; DIMENSION], 3_000);
    for (row, tight) in rows.iter_mut().step_by(one_in).zip(tight_groups(3_000, 2)) {
        *row = tight;
    }
    rows
}

/// A search must reach past the rows the codes cannot tell from its page: a few among
/// even rows, some of the group among tight ones, and far when these are many. A few
/// such rows among others do not count.
#[test]
fn sq8_asks_for_a_width_past_the_rows_its_codes_confuse() {
    let even = widths_for::<Sq8Codec>(&rows_within(&[1.0; DIMENSION], 3_000));
    assert!(
        (11..=40).contains(&even.0) && (51..=100).contains(&even.1),
        "{even:?}"
    );
    let groups = widths_for::<Sq8Codec>(&tight_groups(3_000, 30));
    assert!((60..=130).contains(&groups.0), "{groups:?}");
    for one_in in [1, 2] {
        let most = widths_for::<Sq8Codec>(&partly_tight(one_in));
        assert!(most.0 > TRIAL_WIDTH / 2, "one in {one_in}: {most:?}");
    }
    let few = widths_for::<Sq8Codec>(&partly_tight(6));
    assert!(few.0 < TRIAL_WIDTH / 4, "{few:?}");
}

/// `RaBitQ` codes bound no distance: a search by them is never in doubt.
#[test]
#[cfg(feature = "persistence")]
fn rabitq_asks_for_no_width() {
    assert_eq!(widths_for::<RaBitQCodec>(&tight_groups(3_000, 2)).0, 1);
}

/// The codes are tried when the graph is large enough for them to serve, and when they
/// are made for one that is.
#[test]
fn sq8_tries_its_codes_from_the_size_they_serve_at() {
    let least = Sq8Codec::DEFAULT_MIN_INDEX_SIZE;
    let engine = CachedSimdDistance::new(DistanceMetric::Euclidean, DIMENSION);
    let graph = NativeHnsw::new(engine, 4, 16, least);
    let graph = Backend::<Sq8Codec>::from_inner(graph, DIMENSION);
    let rows = tight_groups(least, 10);
    for row in &rows[..least - 1] {
        graph.insert(row).expect("test: inserted");
    }
    assert_eq!(graph.least_widths.of(10), 0);
    graph.insert(&rows[least - 1]).expect("test: inserted");
    assert!(graph.least_widths.of(10) > TRIAL_WIDTH / 2);

    let quantizer = graph.trained_quantizer().expect("test: trained");
    graph.least_widths.set(0);
    assert!(graph.install_trained_sq8(quantizer).expect("test: coded"));
    assert!(graph.least_widths.of(10) > TRIAL_WIDTH / 2);
}
