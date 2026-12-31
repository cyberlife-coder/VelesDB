//! The distance to weighed codes is the same whatever computes it.

use super::{worth, WeighedQuery, MAX_WEIGHT, VALUES};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

/// A query of `values` and `weights`, and the same one read by the portable code.
fn both(values: &[i16], weights: &[u16]) -> [WeighedQuery; 2] {
    let of = |d: usize| (values[d], weights[d]);
    [
        WeighedQuery::new(values.len(), of),
        WeighedQuery::laid_out(false, values.len(), of),
    ]
}

/// The greatest value a query may have, or the least.
#[allow(clippy::cast_possible_truncation)]
fn ends() -> [i16; 2] {
    [*VALUES.start() as i16, *VALUES.end() as i16]
}

fn expected(values: &[i16], weights: &[u16], codes: &[u8]) -> u64 {
    let square = |((&value, &weight), &code): ((&i16, &u16), &u8)| {
        (i64::from(value) - i64::from(code) * i64::from(weight) / 256).pow(2)
    };
    let sum: i64 = values.iter().zip(weights).zip(codes).map(square).sum();
    sum.unsigned_abs()
}

/// Every length up to nine blocks and a rest, so that each part is read: a sum of 32
/// bits holds eight blocks.
#[test]
fn the_distance_to_weighed_codes_is_exact_at_every_length() {
    let mut draw = StdRng::seed_from_u64(11);
    let [least, most] = ends();
    for length in 0..=300 {
        let mut codes = Vec::new();
        let (mut values, mut weights) = (Vec::new(), Vec::new());
        for _ in 0..length {
            codes.push(draw.random::<u8>());
            values.push(draw.random_range(least..=most));
            weights.push(draw.random_range(0..=MAX_WEIGHT));
        }
        let expected = expected(&values, &weights, &codes);
        for query in both(&values, &weights) {
            assert_eq!(query.squared_l2(&codes), expected, "{length} codes");
        }
    }
}

/// The farthest a value can be from what a code is worth, in every dimension.
#[test]
fn the_farthest_distance_does_not_overflow() {
    let [least, most] = ends();
    for (value, code) in [(most, 0), (least, u8::MAX)] {
        let (values, weights) = (vec![value; 65_536], vec![MAX_WEIGHT; 65_536]);
        let codes = vec![code; 65_536];
        for query in both(&values, &weights) {
            assert_eq!(query.squared_l2(&codes), 65_536 * 11_585 * 11_585);
        }
    }
}

#[test]
fn a_code_is_worth_its_share_of_the_weight() {
    assert_eq!(worth(255, MAX_WEIGHT), 4_095);
    assert_eq!(worth(128, 256), 128);
    assert_eq!(worth(255, 1), 0);
}

#[test]
#[should_panic(expected = "one code per dimension")]
fn a_row_of_another_length_is_refused() {
    let query = WeighedQuery::new(64, |_| (0, 1));
    let _ = query.squared_l2(&[0; 32]);
}
