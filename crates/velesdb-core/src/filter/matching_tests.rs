use super::{like_match, CompiledLikePattern};
use crate::filter::Condition;
use crate::geo_distance::{great_circle_distance_m, DISTANCE_EQUALITY_RESOLUTION_M};
use crate::velesql::CompareOp;
use serde_json::{json, Value};

fn payload(json: serde_json::Value) -> serde_json::Value {
    json
}

const PARIS: (f64, f64) = (48.8566, 2.3522);
const LONDON: (f64, f64) = (51.5074, -0.1278);

/// A payload whose `location` is `(lat, lng)`.
fn located_at((lat, lng): (f64, f64)) -> serde_json::Value {
    payload(json!({"location": {"lat": lat, "lng": lng}}))
}

/// `GEO_DISTANCE(location, lat, lng) operator threshold`.
fn geo_distance((lat, lng): (f64, f64), operator: CompareOp, threshold: f64) -> Condition {
    Condition::GeoDistance {
        field: "location".into(),
        lat,
        lng,
        operator,
        threshold,
    }
}

#[test]
fn geo_distance_eq_is_to_the_millimetre() {
    let london = located_at(LONDON);
    let dist = great_circle_distance_m(LONDON.0, LONDON.1, PARIS.0, PARIS.1)
        .expect("test: valid coordinates");
    let within = dist + DISTANCE_EQUALITY_RESOLUTION_M / 2.0;
    let beyond = dist + DISTANCE_EQUALITY_RESOLUTION_M * 2.0;

    assert!(geo_distance(PARIS, CompareOp::Eq, within).matches(&london));
    assert!(!geo_distance(PARIS, CompareOp::NotEq, within).matches(&london));
    assert!(!geo_distance(PARIS, CompareOp::Eq, beyond).matches(&london));
    assert!(geo_distance(PARIS, CompareOp::NotEq, beyond).matches(&london));
}

// #2310: Haversine gave NaN for this exactly antipodal pair, so the payload
// fell out of every comparison.
#[test]
fn geo_distance_near_the_antipode_is_a_real_distance() {
    let point = located_at((2.5, -120.0));
    assert!(geo_distance((-2.5, 60.0), CompareOp::Gt, 20_000_000.0).matches(&point));
}

// A payload point or a reference point off the globe has no distance, and a
// NaN threshold compares with nothing: `!=` matches no row, like a missing
// location.
#[test]
fn geo_distance_off_globe_point_or_nan_threshold_matches_no_row() {
    let off_globe = located_at((90.5, PARIS.1));
    assert!(!geo_distance(LONDON, CompareOp::NotEq, 0.0).matches(&off_globe));

    let paris = located_at(PARIS);
    assert!(!geo_distance((f64::NAN, LONDON.1), CompareOp::NotEq, 0.0).matches(&paris));
    assert!(!geo_distance(LONDON, CompareOp::NotEq, f64::NAN).matches(&paris));
}

// "No distance" is UNKNOWN, not false: an enclosing NOT must keep it
// unmatched, exactly as it does for a null location, so `NOT (d = x)` and
// `d != x` agree on every row.
#[test]
fn negated_geo_distance_without_a_distance_matches_no_row() {
    let not = |c| Condition::Not {
        condition: Box::new(c),
    };
    let off_globe = located_at((90.5, PARIS.1));
    let paris = located_at(PARIS);
    let null_location = payload(json!({"location": null}));

    let near_london = || geo_distance(LONDON, CompareOp::Lt, 1000.0);
    assert!(!not(near_london()).matches(&null_location));
    assert!(!not(near_london()).matches(&off_globe));
    assert!(!not(geo_distance((95.0, 0.0), CompareOp::Lt, 1000.0)).matches(&paris));
    assert!(!not(geo_distance(LONDON, CompareOp::Eq, f64::NAN)).matches(&paris));
    assert!(!not(geo_distance(LONDON, CompareOp::Eq, 5.0)).matches(&off_globe));

    // A defined distance still negates normally, and a non-point value is
    // known not to satisfy the predicate.
    assert!(not(near_london()).matches(&paris));
    assert!(not(near_london()).matches(&payload(json!({"location": "Paris"}))));
}

// Verify that comparing against null never matches ordering predicates.
// Previously compare_values returned 0 for incompatible types, causing
// `null >= N` and `null <= N` to spuriously return true (SQL UNKNOWN ≠ true).
#[test]
fn null_field_never_matches_ordering_predicates() {
    let p = payload(json!({"price": null}));
    let n = json!(100);

    assert!(!Condition::Gt {
        field: "price".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Gte {
        field: "price".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Lt {
        field: "price".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Lte {
        field: "price".into(),
        value: n.clone()
    }
    .matches(&p));
}

// A boolean field must not match numeric ordering predicates.
#[test]
fn bool_field_never_matches_numeric_ordering() {
    let p = payload(json!({"active": true}));
    let n = json!(1);

    assert!(!Condition::Gte {
        field: "active".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Lte {
        field: "active".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Gt {
        field: "active".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Lt {
        field: "active".into(),
        value: n.clone()
    }
    .matches(&p));
}

// Booleans order `false < true`, as ORDER BY and the graph range index do;
// a `NOT` must not invert a comparison that was decided wrongly as false.
#[test]
fn bool_field_orders_against_bool_literal() {
    let p = payload(json!({"active": true}));
    let t = json!(true);
    let f = json!(false);
    let cases = [
        (
            Condition::Gte {
                field: "active".into(),
                value: t.clone(),
            },
            true,
        ),
        (
            Condition::Lte {
                field: "active".into(),
                value: t.clone(),
            },
            true,
        ),
        (
            Condition::Gt {
                field: "active".into(),
                value: t.clone(),
            },
            false,
        ),
        (
            Condition::Gt {
                field: "active".into(),
                value: f.clone(),
            },
            true,
        ),
        (
            Condition::Lt {
                field: "active".into(),
                value: f,
            },
            false,
        ),
    ];
    for (leaf, expected) in cases {
        let negated = Condition::Not {
            condition: Box::new(leaf.clone()),
        };
        assert_eq!(leaf.matches(&p), expected, "{leaf:?}");
        assert_eq!(negated.matches(&p), !expected, "NOT {leaf:?}");
    }
}

// A string field must not match a numeric comparison operand.
#[test]
fn string_field_never_matches_number_operand() {
    let p = payload(json!({"name": "alice"}));
    let n = json!(100);

    assert!(!Condition::Gt {
        field: "name".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Gte {
        field: "name".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Lt {
        field: "name".into(),
        value: n.clone()
    }
    .matches(&p));
    assert!(!Condition::Lte {
        field: "name".into(),
        value: n.clone()
    }
    .matches(&p));
}

// Sanity: numeric ordering still works for same-type comparisons.
#[test]
fn numeric_ordering_same_type() {
    let p = payload(json!({"price": 50}));

    assert!(Condition::Gt {
        field: "price".into(),
        value: json!(10)
    }
    .matches(&p));
    assert!(Condition::Gte {
        field: "price".into(),
        value: json!(50)
    }
    .matches(&p));
    assert!(!Condition::Gt {
        field: "price".into(),
        value: json!(50)
    }
    .matches(&p));
    assert!(Condition::Lt {
        field: "price".into(),
        value: json!(100)
    }
    .matches(&p));
    assert!(Condition::Lte {
        field: "price".into(),
        value: json!(50)
    }
    .matches(&p));
    assert!(!Condition::Lt {
        field: "price".into(),
        value: json!(50)
    }
    .matches(&p));
}

// ---- LIKE precompiled-pattern equivalence (PERF7) ----

/// Independent oracle: greedy backtracking wildcard matcher, deliberately a
/// *different* algorithm from the production rolling-DP so it cross-checks
/// results rather than re-deriving them the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RTok {
    AnySeq,
    AnyOne,
    Lit(char),
}

/// Independent oracle tokenizer: one token per pattern *character*.
fn ref_tokenize(pattern: &str) -> Vec<RTok> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                out.push(RTok::Lit(chars[i + 1]));
                i += 2;
            }
            '%' => {
                out.push(RTok::AnySeq);
                i += 1;
            }
            '_' => {
                out.push(RTok::AnyOne);
                i += 1;
            }
            c => {
                out.push(RTok::Lit(c));
                i += 1;
            }
        }
    }
    out
}

/// Independent oracle: backtracking over the text's *characters*. ILIKE
/// compares two characters by their full lowercase mappings, one original
/// character against one, so a character whose lowercase is two scalars
/// (`İ` → `i̇`) still fills a single `_`.
fn ref_like(text: &str, pattern: &str, case_insensitive: bool) -> bool {
    let same = |a: char, b: char| {
        if case_insensitive {
            a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    let text: Vec<char> = text.chars().collect();
    let toks = ref_tokenize(pattern);
    let (mut i, mut j) = (0usize, 0usize);
    let (mut star_j, mut star_i): (Option<usize>, usize) = (None, 0);
    while i < text.len() {
        let step = j < toks.len()
            && match toks[j] {
                RTok::AnyOne => true,
                RTok::Lit(c) => same(text[i], c),
                RTok::AnySeq => false,
            };
        if step {
            i += 1;
            j += 1;
        } else if j < toks.len() && toks[j] == RTok::AnySeq {
            star_j = Some(j);
            star_i = i;
            j += 1;
        } else if let Some(sj) = star_j {
            j = sj + 1;
            star_i += 1;
            i = star_i;
        } else {
            return false;
        }
    }
    while j < toks.len() && toks[j] == RTok::AnySeq {
        j += 1;
    }
    j == toks.len()
}

#[test]
fn like_precompiled_matches_reference_over_batch() {
    // Each entry: (pattern, case_insensitive). Interleaved to force cache
    // recompiles and re-hits within one run.
    let patterns: &[(&str, bool)] = &[
        ("hello", false),
        ("%foo%", false),
        ("h_llo", false),
        ("%", false),
        ("", false),
        ("a%b%c", false),
        ("50\\%", false), // escaped percent → literal '%'
        ("a\\_b", false), // escaped underscore → literal '_'
        ("%ARIS", true),  // ILIKE wildcard prefix
        ("PaRiS", true),  // ILIKE mixed case, no wildcard
        ("caf%", true),   // ILIKE over non-ASCII text
        ("_bc", false),
        ("%%%%a", false), // collapsed consecutive %
        ("caf_", false),  // `_` over a two-byte character
        ("__", true),     // ILIKE: `İ` lowercases to two scalars
        ("_", true),
        ("i%", true),
        ("hello", false), // repeat first pattern (pure cache hit)
    ];
    // A batch of candidate texts covering matches, non-matches, casing,
    // literal wildcards, and unicode.
    let candidates = [
        "hello", "Hello", "HELLO", "hallo", "h_llo", "foobar", "xxfooxx", "abc", "aXbYc", "50%",
        "50x", "a_b", "aXb", "paris", "PARIS", "Paris", "café", "CAFÉ", "", "bc", "zbc", "İ", "é",
        "日本",
    ];

    for &(pattern, ci) in patterns {
        // Run the SAME pattern across the whole candidate batch: the first
        // call compiles, the rest are cache hits. Every row must equal both
        // the independent oracle and a freshly-compiled pattern (proving the
        // reused compiled form is not stateful across candidates).
        for text in candidates {
            let via_cache = like_match(text, pattern, ci);
            let expected = ref_like(text, pattern, ci);
            assert_eq!(
                via_cache,
                Some(expected),
                "cache path diverged from reference: pattern={pattern:?} ci={ci} text={text:?}"
            );

            let mut fresh = CompiledLikePattern::compile(pattern, ci);
            assert_eq!(
                fresh.run(text),
                expected,
                "fresh compile diverged: pattern={pattern:?} ci={ci} text={text:?}"
            );
        }
    }
}

#[test]
fn like_cache_switches_case_flag_for_same_pattern() {
    // Same pattern bytes, different case-sensitivity, alternated: the cache
    // key includes the case flag, so results must never bleed across.
    for _ in 0..8 {
        assert_eq!(like_match("PARIS", "paris", false), Some(false)); // LIKE: case matters
        assert_eq!(like_match("PARIS", "paris", true), Some(true)); // ILIKE: case ignored
        assert_eq!(like_match("paris", "paris", false), Some(true));
        assert_eq!(like_match("PaRiS", "paris", true), Some(true));
    }
}

// Sanity: string ordering still works.
#[test]
fn string_ordering_same_type() {
    let p = payload(json!({"name": "bob"}));

    assert!(Condition::Gt {
        field: "name".into(),
        value: json!("alice")
    }
    .matches(&p));
    assert!(Condition::Gte {
        field: "name".into(),
        value: json!("bob")
    }
    .matches(&p));
    assert!(Condition::Lt {
        field: "name".into(),
        value: json!("charlie")
    }
    .matches(&p));
    assert!(Condition::Lte {
        field: "name".into(),
        value: json!("bob")
    }
    .matches(&p));
}

#[test]
fn test_two_integers_compare_exactly_beyond_f64_precision() {
    // 2^53 and 2^53 + 1 are one f64: compared as floats they are equal.
    let payload = json!({"n": 9_007_199_254_740_992_u64});
    let eq = Condition::eq("n", json!(9_007_199_254_740_993_u64));
    let lt = Condition::Lt {
        field: "n".to_string(),
        value: json!(9_007_199_254_740_993_u64),
    };
    assert!(!eq.matches(&payload));
    assert!(lt.matches(&payload));
    let floats = Condition::eq("n", json!(9_007_199_254_740_992.0_f64));
    assert!(floats.matches(&payload), "an integer equals its float");
}

#[test]
fn test_an_integer_and_a_float_order_exactly() {
    // 2^53 + 1 > 2^53.0, though both are the same f64.
    let payload = json!({"n": 9_007_199_254_740_993_u64});
    let gt = Condition::Gt {
        field: "n".to_string(),
        value: json!(9_007_199_254_740_992.0_f64),
    };
    assert!(gt.matches(&payload));
}

#[test]
fn test_an_integer_equals_a_float_only_at_its_exact_value() {
    // As `>` holds between them, `=` cannot: 2^53 + 1 is not 2^53.0.
    let eq = |n: serde_json::Value, value: serde_json::Value| {
        Condition::Eq {
            field: "n".to_string(),
            value,
        }
        .matches(&json!({ "n": n }))
    };
    assert!(!eq(
        json!(9_007_199_254_740_993_u64),
        json!(9_007_199_254_740_992.0_f64)
    ));
    assert!(eq(
        json!(9_007_199_254_740_992_u64),
        json!(9_007_199_254_740_992.0_f64)
    ));
    assert!(eq(json!(3), json!(3.0)));
}

#[test]
fn test_in_binary_search_finds_an_array_member() {
    // Adversarial review probe: over the binary-search threshold, every array
    // in the list is `json_value_cmp`-equal to every other (arrays order by
    // type rank only), so the sorted list keeps them adjacent but the lower
    // bound is position 0 whatever the probe is. A member past position 0 is
    // reported absent — the comment's claim that "a hit can only sit at the
    // lower bound" is false for array/object members.
    let values: Vec<serde_json::Value> = (0..17).map(|i| json!([i])).collect();
    let cond = Condition::In {
        field: "arr".to_string(),
        values: values.into(),
    };
    for i in 0..17 {
        assert!(
            cond.matches(&json!({ "arr": [i] })),
            "member [{i}] of the IN list must match"
        );
    }
}

#[test]
fn test_in_binary_search_over_a_public_unsorted_list() {
    // `Condition::is_in` and `Deserialize` both build `Condition::In` without
    // the `convert_in` sort the binary search's doc cites as the guarantee —
    // a publicly constructible >16 list violates the partition precondition.
    // In a debug build this trips the sortedness debug_assert; in release it
    // silently answers wrong. Either way the public path cannot reach the
    // member.
    let values: Vec<serde_json::Value> = (0..17).rev().map(serde_json::Value::from).collect();
    let cond = Condition::is_in("n", values);
    assert!(
        cond.matches(&json!({ "n": 0 })),
        "member 0 of the IN list must match"
    );
}

#[test]
fn test_point_ids_accepts_an_integer_valued_float() {
    // `id = 5.0` names point 5 — `values_equal` calls 5 and 5.0 equal, so
    // the point-id lookup must resolve it rather than fall back to a scan.
    let eq = Condition::Eq {
        field: crate::filter::POINT_ID_FIELD.to_string(),
        value: json!(5.0),
    };
    assert_eq!(eq.point_ids(), Some(vec![5]));

    let in_list = Condition::is_in(crate::filter::POINT_ID_FIELD, vec![json!(5.0), json!(7)]);
    assert_eq!(in_list.point_ids(), Some(vec![5, 7]));

    // A float of 2^53 or more: the filter itself must decide.
    let large = json!(9_007_199_254_740_992.0_f64);
    assert_eq!(ids_named(vec![large.clone()]), None);
    assert_eq!(ids_named(vec![json!(1), large]), None);
}

fn ids_named(values: Vec<Value>) -> Option<Vec<u64>> {
    Condition::is_in(crate::filter::POINT_ID_FIELD, values).point_ids()
}

/// What no id equals names no point, and leaves the others named.
#[test]
fn point_ids_leaves_out_what_no_id_equals() {
    for value in [
        json!("1"),
        json!(5.5),
        json!(-1),
        json!(-0.5),
        json!(null),
        json!(true),
    ] {
        let condition = Condition::Eq {
            field: crate::filter::POINT_ID_FIELD.to_string(),
            value: value.clone(),
        };
        assert_eq!(condition.point_ids(), Some(Vec::new()), "{value}");
        assert!(
            !(0..3).any(|id| condition.matches_point(id, None)),
            "{value}"
        );
        assert_eq!(
            ids_named(vec![json!(2), value.clone(), json!(1)]),
            Some(vec![1, 2]),
            "{value}"
        );
    }
}

/// An empty `IN` / `CONTAINS ANY` list is an empty disjunction: false for
/// every row, a `null` or absent field included, so its negation admits
/// that row — it is not UNKNOWN, no comparison with the field being made.
#[test]
fn an_empty_disjunction_is_false_even_on_a_null_field() {
    let empty_in = Condition::is_in("x", vec![]);
    let empty_any = Condition::ArrayContainsAny {
        field: "x".to_string(),
        values: vec![],
    };
    for leaf in [empty_in, empty_any] {
        let negated = Condition::Not {
            condition: Box::new(leaf.clone()),
        };
        for row in [json!({"x": null}), json!({}), json!({"x": ["a"]})] {
            assert!(!leaf.matches(&row), "{leaf:?} on {row}");
            assert!(negated.matches(&row), "NOT {leaf:?} on {row}");
        }
    }
}

// `_` is one character, not one byte (UTF-8 text).

#[test]
fn like_underscore_matches_one_multibyte_character() {
    assert_eq!(like_match("café", "caf_", false), Some(true));
    assert_eq!(like_match("日本語", "日_語", false), Some(true));
    assert_eq!(like_match("日本", "日_語", false), Some(false));
}

#[test]
fn like_underscore_never_splits_a_character() {
    // "é" is two bytes: two `_` used to match it, one byte each.
    assert_eq!(like_match("é", "__", false), Some(false));
    assert_eq!(like_match("é", "_", false), Some(true));
}

/// `İ` lowercases to two scalars (`i` + U+0307): ILIKE must still read it
/// as the one character it is, so `__` does not match it and `_` does.
#[test]
fn ilike_reads_a_character_whose_lowercase_expands_as_one() {
    assert_eq!(like_match("İ", "__", true), Some(false));
    assert_eq!(like_match("İ", "_", true), Some(true));
    assert_eq!(like_match("İstanbul", "İSTANBUL", true), Some(true));
}

#[test]
fn ilike_underscore_matches_one_multibyte_character() {
    assert_eq!(like_match("CAFÉ", "caf_", true), Some(true));
    assert_eq!(like_match("Ÿes", "_ES", true), Some(true));
}

#[test]
fn like_escape_takes_a_whole_multibyte_character() {
    assert_eq!(like_match("aé", "a\\é", false), Some(true));
    assert_eq!(like_match("ax", "a\\é", false), Some(false));
}

/// Arrays and objects compare their numbers by value, as scalars do: a
/// payload written as `[1.0, 2.0]` (Python, JS) equals the literal `[1, 2]`,
/// and `!=` must not let it through.
#[test]
fn composite_equality_compares_member_numbers_by_value() {
    let p = payload(json!({"v": [1.0, 2.0], "o": {"a": 1.0, "n": [0.0]}}));
    assert!(Condition::eq("o.a", 1).matches(&p), "the scalar rule");
    assert!(Condition::eq("v", json!([1, 2])).matches(&p));
    assert!(Condition::eq("o", json!({"a": 1, "n": [-0.0]})).matches(&p));
    assert!(Condition::is_in("v", vec![json!([1, 2])]).matches(&p));
    assert!(!Condition::neq("v", json!([1, 2])).matches(&p));
}

#[test]
fn composite_equality_still_tells_different_members_apart() {
    let p = payload(json!({"v": [1.0, 2.0], "o": {"a": 1.0}}));
    for other in [json!([1, 2.5]), json!([2, 1]), json!([1]), json!([1, 2, 3])] {
        assert!(!Condition::eq("v", other.clone()).matches(&p), "{other}");
    }
    for other in [
        json!({"a": 2}),
        json!({"b": 1}),
        json!({"a": 1, "b": 1}),
        json!({}),
    ] {
        assert!(!Condition::eq("o", other.clone()).matches(&p), "{other}");
    }
}
