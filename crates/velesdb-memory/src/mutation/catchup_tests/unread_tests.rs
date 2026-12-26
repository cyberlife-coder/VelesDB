//! The online copy reads the source it migrates while it serves: a fact it
//! cannot read stops it, and nothing is taken away at the destination.

use super::TestRig;
use crate::unread_fact_tests::damage;
use crate::Metadata;

#[test]
fn a_base_copy_stops_at_a_fact_it_cannot_read() {
    let rig = TestRig::new();
    let id = rig.source.remember("alpha", &[], None).expect("alpha");
    let copy = rig.start();
    damage(&rig.root.path().join("source"), "alpha");

    let refused = copy.copy_base().expect_err("alpha cannot be read");

    assert!(
        refused.to_string().contains(&format!("fact {id} ")),
        "{refused}"
    );
    assert!(!rig.destination.migration_contains(id).expect("destination"));
}

/// A fact the journal names and the source cannot read is not one the source
/// deleted.
#[test]
fn a_replay_does_not_delete_the_fact_it_cannot_read() {
    let rig = TestRig::new();
    let id = rig.source.remember("alpha", &[], None).expect("alpha");
    let copy = rig.start();
    copy.copy_base().expect("base copy");
    let mut metadata = Metadata::new();
    metadata.insert("version".to_owned(), "second".into());
    rig.source
        .remember("alpha", &[], Some(&metadata))
        .expect("overwrite");
    damage(&rig.root.path().join("source"), "second");

    let refused = copy.catch_up_batch().expect_err("alpha cannot be read");

    assert!(
        refused.to_string().contains(&format!("fact {id} ")),
        "{refused}"
    );
    assert!(
        rig.destination.migration_contains(id).expect("destination"),
        "the fact copied before is still there"
    );
    assert_eq!(rig.journal.compacted_through(), 0, "to be replayed again");
}
