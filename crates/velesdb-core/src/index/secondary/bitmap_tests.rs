//! Tests for `SecondaryIndex::to_bitmap` over `IdSet` buckets.

#[cfg(test)]
mod tests {
    use crate::index::secondary::{IdSet, JsonValue, SecondaryIndex};
    use parking_lot::RwLock;
    use std::collections::BTreeMap;

    /// Creates a B-tree secondary index with the given entries.
    fn make_btree_index(entries: Vec<(JsonValue, Vec<u64>)>) -> SecondaryIndex {
        let mut tree = BTreeMap::new();
        for (key, ids) in entries {
            let mut set = IdSet::default();
            for id in ids {
                set.insert(id);
            }
            tree.insert(key, set);
        }
        SecondaryIndex::BTree(RwLock::new(tree))
    }

    #[test]
    fn bounded_and_unbounded_ranges_agree_when_all_postings_fit() {
        use std::ops::Bound::Unbounded;
        let key = JsonValue::String("indexed".to_owned());
        let index = make_btree_index(vec![(key, vec![2, 5])]);
        let all = index
            .range_bitmap(Unbounded, Unbounded)
            .expect("both postings fit in a bitmap");
        assert_eq!(all.iter().collect::<Vec<_>>(), vec![2, 5]);
        assert_eq!(
            index.range_bitmap_with_limit(Unbounded, Unbounded, Some(2)),
            Some(all)
        );
        assert!(index
            .range_bitmap_with_limit(Unbounded, Unbounded, Some(1))
            .is_none());
    }

    #[test]
    fn range_budget_stops_at_the_first_bucket_that_exceeds_it() {
        use crate::index::secondary::range_bitmap_from_buckets;
        let buckets = [
            IdSet::from(vec![1, 2]),
            IdSet::from(vec![3]),
            IdSet::from(vec![4, 5]),
        ];
        for (budget, visits, complete) in [
            (Some(1), 1, false),
            (Some(2), 2, false),
            (Some(5), 3, true),
            (None, 3, true),
        ] {
            let mut visited = 0;
            let bitmap =
                range_bitmap_from_buckets(buckets.iter().inspect(|_| visited += 1), budget);
            assert_eq!(visited, visits, "budget {budget:?}");
            assert_eq!(
                bitmap.map(|ids| ids.len()),
                complete.then_some(5),
                "budget {budget:?}"
            );
        }
    }

    #[test]
    fn test_to_bitmap_returns_matching_ids() {
        let key = JsonValue::String("tech".to_string());
        let index = make_btree_index(vec![(key.clone(), vec![1, 5, 42])]);

        let bm = index.to_bitmap(&key).expect("test: ids within u32 range");
        assert_eq!(bm.len(), 3);
        assert!(bm.contains(1));
        assert!(bm.contains(5));
        assert!(bm.contains(42));
    }

    #[test]
    fn test_to_bitmap_returns_empty_for_missing_value() {
        let key = JsonValue::String("tech".to_string());
        let missing = JsonValue::String("science".to_string());
        let index = make_btree_index(vec![(key, vec![1, 2, 3])]);

        let bm = index
            .to_bitmap(&missing)
            .expect("test: ids within u32 range");
        assert!(bm.is_empty());
    }

    #[test]
    fn test_to_bitmap_returns_none_when_id_exceeds_u32_max() {
        let key = JsonValue::String("mixed".to_string());
        let large_id = u64::from(u32::MAX) + 1;
        let index = make_btree_index(vec![(key.clone(), vec![10, large_id, 20])]);

        // An ID above u32::MAX cannot be represented in the Roaring bitmap.
        // Rather than silently drop it (which would make a bitmap-only caller
        // miss a real match), `to_bitmap` must signal incompleteness via `None`
        // so the caller falls back to a full scan.
        assert!(
            index.to_bitmap(&key).is_none(),
            "bitmap must be None (incomplete) when an ID exceeds u32::MAX"
        );
    }

    #[test]
    fn test_range_bitmap_returns_none_when_id_exceeds_u32_max() {
        use std::ops::Bound;
        let key = JsonValue::Number(crate::index::secondary::F64Key::from(5.0));
        let large_id = u64::from(u32::MAX) + 7;
        let index = make_btree_index(vec![(key, vec![large_id])]);

        assert!(
            index
                .range_bitmap(Bound::Unbounded, Bound::Unbounded)
                .is_none(),
            "range bitmap must be None when an in-range ID exceeds u32::MAX"
        );
    }

    #[test]
    fn test_to_bitmap_empty_id_list() {
        let key = JsonValue::String("empty".to_string());
        let index = make_btree_index(vec![(key.clone(), vec![])]);

        let bm = index.to_bitmap(&key).expect("test: ids within u32 range");
        assert!(bm.is_empty());
    }

    #[test]
    fn test_to_bitmap_numeric_key() {
        let key = JsonValue::Number(crate::index::secondary::F64Key::from(42.0));
        let index = make_btree_index(vec![(key.clone(), vec![100, 200])]);

        let bm = index.to_bitmap(&key).expect("test: ids within u32 range");
        assert_eq!(bm.len(), 2);
        assert!(bm.contains(100));
        assert!(bm.contains(200));
    }

    #[test]
    fn test_to_bitmap_bool_key() {
        let key = JsonValue::Bool(true);
        let index = make_btree_index(vec![(key.clone(), vec![7, 13])]);

        let bm = index.to_bitmap(&key).expect("test: ids within u32 range");
        assert_eq!(bm.len(), 2);
        assert!(bm.contains(7));
        assert!(bm.contains(13));
    }

    /// `btree_range_is_valid` must agree with the B-tree `range` itself on
    /// every bound pair: `true` exactly when `range` does not panic.
    /// (`BTreeSet::range` is `BTreeMap::range` over the set's keys, with the
    /// same panics.)
    #[test]
    fn test_btree_range_is_valid_matches_btreemap_range() {
        use crate::index::secondary::btree_range_is_valid;
        use std::collections::BTreeSet;
        use std::ops::Bound;

        let set: BTreeSet<i32> = (0..3).collect();
        let bounds = |k: i32| [Bound::Included(k), Bound::Excluded(k), Bound::Unbounded];
        for a in 0..3 {
            for b in 0..3 {
                for start in bounds(a) {
                    for end in bounds(b) {
                        let panics = std::panic::catch_unwind(|| {
                            set.range((start, end)).count();
                        })
                        .is_err();
                        assert_eq!(
                            btree_range_is_valid(&start, &end),
                            !panics,
                            "start={start:?} end={end:?}"
                        );
                    }
                }
            }
        }
    }

    // =====================================================================
    // range_bitmap tests
    // =====================================================================

    /// Creates a numeric B-tree index with prices 10, 20, 30, 40, 50
    /// mapped to IDs 1, 2, 3, 4, 5.
    fn make_price_index() -> SecondaryIndex {
        use crate::index::secondary::F64Key;
        make_btree_index(vec![
            (JsonValue::Number(F64Key::from(10.0)), vec![1]),
            (JsonValue::Number(F64Key::from(20.0)), vec![2]),
            (JsonValue::Number(F64Key::from(30.0)), vec![3]),
            (JsonValue::Number(F64Key::from(40.0)), vec![4]),
            (JsonValue::Number(F64Key::from(50.0)), vec![5]),
        ])
    }

    #[test]
    fn test_range_bitmap_exclusive_lower() {
        use std::ops::Bound;
        let index = make_price_index();
        let key30 = JsonValue::Number(crate::index::secondary::F64Key::from(30.0));

        // (30, +inf) => IDs 4, 5
        let bm = index
            .range_bitmap(Bound::Excluded(&key30), Bound::Unbounded)
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 2);
        assert!(bm.contains(4));
        assert!(bm.contains(5));
    }

    #[test]
    fn test_range_bitmap_inclusive_lower() {
        use std::ops::Bound;
        let index = make_price_index();
        let key30 = JsonValue::Number(crate::index::secondary::F64Key::from(30.0));

        // [30, +inf) => IDs 3, 4, 5
        let bm = index
            .range_bitmap(Bound::Included(&key30), Bound::Unbounded)
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 3);
        assert!(bm.contains(3));
        assert!(bm.contains(4));
        assert!(bm.contains(5));
    }

    #[test]
    fn test_range_bitmap_exclusive_upper() {
        use std::ops::Bound;
        let index = make_price_index();
        let key30 = JsonValue::Number(crate::index::secondary::F64Key::from(30.0));

        // (-inf, 30) => IDs 1, 2
        let bm = index
            .range_bitmap(Bound::Unbounded, Bound::Excluded(&key30))
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 2);
        assert!(bm.contains(1));
        assert!(bm.contains(2));
    }

    #[test]
    fn test_range_bitmap_inclusive_upper() {
        use std::ops::Bound;
        let index = make_price_index();
        let key30 = JsonValue::Number(crate::index::secondary::F64Key::from(30.0));

        // (-inf, 30] => IDs 1, 2, 3
        let bm = index
            .range_bitmap(Bound::Unbounded, Bound::Included(&key30))
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 3);
        assert!(bm.contains(1));
        assert!(bm.contains(2));
        assert!(bm.contains(3));
    }

    #[test]
    fn test_range_bitmap_closed_interval() {
        use std::ops::Bound;
        let index = make_price_index();
        let key20 = JsonValue::Number(crate::index::secondary::F64Key::from(20.0));
        let key40 = JsonValue::Number(crate::index::secondary::F64Key::from(40.0));

        // [20, 40] => IDs 2, 3, 4
        let bm = index
            .range_bitmap(Bound::Included(&key20), Bound::Included(&key40))
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 3);
        assert!(bm.contains(2));
        assert!(bm.contains(3));
        assert!(bm.contains(4));
    }

    /// Bounds that order backwards are an empty range, whatever their kind —
    /// not the panic `BTreeMap::range` answers them with.
    #[test]
    fn test_range_bitmap_backwards_bounds_is_empty() {
        use std::ops::Bound::{Excluded, Included};
        let index = make_price_index();
        let key20 = JsonValue::Number(crate::index::secondary::F64Key::from(20.0));
        let key40 = JsonValue::Number(crate::index::secondary::F64Key::from(40.0));

        for (low, high) in [
            (Included(&key40), Included(&key20)),
            (Excluded(&key40), Included(&key20)),
            (Included(&key40), Excluded(&key20)),
            (Excluded(&key20), Excluded(&key20)),
        ] {
            let bm = index
                .range_bitmap(low, high)
                .expect("test: an empty range is a complete answer");
            assert!(bm.is_empty(), "({low:?}, {high:?})");
        }
        let bm = index
            .range_bitmap(Included(&key20), Included(&key20))
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 1, "an equal inclusive pair is one key");
    }

    #[test]
    fn test_range_bitmap_empty_result() {
        use std::ops::Bound;
        let index = make_price_index();
        let key999 = JsonValue::Number(crate::index::secondary::F64Key::from(999.0));

        // (999, +inf) => empty
        let bm = index
            .range_bitmap(Bound::Excluded(&key999), Bound::Unbounded)
            .expect("test: ids within u32 range");
        assert!(bm.is_empty());
    }

    #[test]
    fn test_range_bitmap_all_values() {
        use std::ops::Bound;
        let index = make_price_index();

        // (-inf, +inf) => all IDs
        let bm = index
            .range_bitmap(Bound::Unbounded, Bound::Unbounded)
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 5);
    }

    #[test]
    fn test_range_bitmap_none_when_in_range_id_overflows_u32() {
        use std::ops::Bound;
        let large_id = u64::from(u32::MAX) + 1;
        let index = make_btree_index(vec![
            (
                JsonValue::Number(crate::index::secondary::F64Key::from(10.0)),
                vec![1, large_id],
            ),
            (
                JsonValue::Number(crate::index::secondary::F64Key::from(20.0)),
                vec![2],
            ),
        ]);
        let low_bound = JsonValue::Number(crate::index::secondary::F64Key::from(5.0));

        // (5, +inf) spans key 10 whose posting list contains an id > u32::MAX.
        // The range bitmap cannot represent it, so it must signal `None`
        // (incomplete) instead of silently dropping the high id.
        assert!(
            index
                .range_bitmap(Bound::Excluded(&low_bound), Bound::Unbounded)
                .is_none(),
            "range bitmap must be None when any in-range id overflows u32"
        );

        // A sub-range that excludes the overflowing posting list stays exact.
        let above_overflow_bound = JsonValue::Number(crate::index::secondary::F64Key::from(15.0));
        let bm = index
            .range_bitmap(Bound::Excluded(&above_overflow_bound), Bound::Unbounded)
            .expect("test: ids within u32 range");
        assert_eq!(bm.len(), 1);
        assert!(bm.contains(2));
    }
}
