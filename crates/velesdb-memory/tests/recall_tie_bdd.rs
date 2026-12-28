//! Score ties in `recall_fused`: ranked by ascending id, so one memory of the
//! tied ones seeds the graph walk whatever the write order.

#![cfg(feature = "persistence")]

mod common;

use common::service;
use velesdb_memory::FusionOptions;

/// Two memories of the same words tie on the vector score, and the one with
/// the lower id seeds the graph walk, whichever was stored first: only what
/// it is related to is reached.
#[test]
fn of_two_equally_similar_memories_the_lower_id_seeds_the_graph_walk() {
    let tied = ["parser ships rust", "rust ships parser"];
    for order in [[0, 1], [1, 0]] {
        // Given two tied memories, each related to a fact unlike the query
        let (_dir, svc) = service();
        let mut pairs: Vec<(u64, u64)> = order
            .map(|i| {
                let memory = svc.remember(tied[i], &[], None).expect("remember");
                let related = ["xyzzy quux", "frobnicate plugh"][i];
                let related = svc.remember(related, &[], None).expect("remember");
                svc.relate(memory, related, "see").expect("relate");
                (memory, related)
            })
            .to_vec();
        pairs.sort_unstable();

        // When recalling three memories by the words the two share
        let hits = svc
            .recall_fused("rust parser ships", 3, None, FusionOptions::default())
            .expect("recall_fused");

        // Then the lower id leads, and its related fact alone comes with them
        let ids: Vec<u64> = hits.iter().map(|hit| hit.id).collect();
        let [(lower, reached), (higher, _)] = pairs[..] else {
            unreachable!("test: two pairs")
        };
        assert_eq!(ids, [lower, higher, reached]);
    }
}
