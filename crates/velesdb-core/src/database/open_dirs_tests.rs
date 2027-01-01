//! Tests for the claims on collection directories, on [`OpenDirs`] alone.
//! What a create, a getter and a delete make of them is in
//! `one_directory_tests.rs` and `failed_open_tests.rs`.

use super::{dir_id, OpenDirs, Unopened, REFUSALS_KEPT};

fn damaged(reason: &str) -> Unopened {
    Unopened::Damaged(reason.to_string())
}

/// A claim that is dropped gives the directory back; one that is kept
/// holds it until the name is released.
#[test]
fn a_claim_dropped_gives_the_directory_back_and_one_kept_holds_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();

    drop(
        dirs.claim("docs", tmp.path(), |_| Ok(None))
            .unwrap()
            .unwrap(),
    );
    let again = dirs.claim("other", tmp.path(), |_| Ok(None)).unwrap();
    assert!(again.is_ok(), "a dropped claim leaves the directory free");

    again.unwrap().keep();
    let refused = dirs.claim("docs", tmp.path(), |_| Ok(None)).unwrap();
    assert_eq!(refused.unwrap_err(), "other");

    dirs.release("other");
    assert!(dirs
        .claim("docs", tmp.path(), |_| Ok(None))
        .unwrap()
        .is_ok());
}

/// The name that holds a directory claims it again without taking it from
/// itself: the second claim, dropped, leaves the first in place.
#[test]
fn a_claim_by_the_holder_does_not_give_the_directory_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();
    dirs.claim("docs", tmp.path(), |_| Ok(None))
        .unwrap()
        .unwrap()
        .keep();

    drop(
        dirs.claim("docs", tmp.path(), |_| Ok(None))
            .unwrap()
            .unwrap(),
    );

    let refused = dirs.claim("other", tmp.path(), |_| Ok(None)).unwrap();
    assert_eq!(refused.unwrap_err(), "docs");
}

/// A claim removes, when it is dropped, only the entry it still holds. An
/// entry another name's create put under the same identity in between —
/// the directory was removed and made again — is that create's.
#[test]
fn a_claim_dropped_leaves_an_entry_that_was_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();
    let of_the_getter = dirs
        .claim("alias", tmp.path(), |_| Ok(None))
        .unwrap()
        .unwrap();
    dirs.by_dir
        .lock()
        .insert(dir_id(tmp.path()).unwrap(), "docs".to_string());

    drop(of_the_getter);

    let refused = dirs.claim("alias", tmp.path(), |_| Ok(None)).unwrap();
    assert_eq!(
        refused.unwrap_err(),
        "docs",
        "the claim of 'docs' was removed by the drop of another's"
    );
}

/// A create makes its directory and claims it in one step: what is at the
/// path already is not claimed, and is reported as it is.
#[test]
fn a_directory_that_exists_is_not_made_and_not_claimed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("docs");
    std::fs::create_dir(&dir).unwrap();
    let dirs = OpenDirs::default();

    let error = dirs.make_and_claim("docs", &dir).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(
        dirs.claim("other", &dir, |_| Ok(None)).unwrap().is_ok(),
        "a create that made nothing claimed the directory"
    );
}

/// The directory a create made is claimed for it as it is made: a getter
/// of another name that leads to it is refused from then on.
#[test]
fn a_directory_made_is_claimed_for_the_name_that_made_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("docs");
    let dirs = OpenDirs::default();

    let made = dirs.make_and_claim("docs", &dir).unwrap();

    assert!(dir.is_dir());
    assert_eq!(
        dirs.claim("alias", &dir, |_| Ok(None))
            .unwrap()
            .unwrap_err(),
        "docs"
    );
    drop(made);
    assert!(
        dirs.claim("alias", &dir, |_| Ok(None)).unwrap().is_ok(),
        "a create that failed gives its directory back"
    );
}

/// A directory that is not there cannot be claimed, and the error says
/// so: a getter of a name with no directory finds no collection.
#[test]
fn a_directory_that_is_not_there_is_not_claimed() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();

    let error = dirs
        .claim("docs", &tmp.path().join("docs"), |_| Ok(None))
        .unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn a_refusal_is_news_once_for_a_name_and_its_holder() {
    let dirs = OpenDirs::default();

    assert!(dirs.refusal_is_news("alias", "docs"));
    assert!(!dirs.refusal_is_news("alias", "docs"));
    assert!(dirs.refusal_is_news("alias", "other"), "another holder");
    assert!(dirs.refusal_is_news("second", "other"), "another name");

    dirs.release("other");
    assert!(
        dirs.refusal_is_news("alias", "other"),
        "a holder that is deleted takes the refusals in its favour with it"
    );
}

#[test]
fn the_refusals_remembered_are_bounded() {
    let dirs = OpenDirs::default();
    for n in 0..=REFUSALS_KEPT {
        assert!(dirs.refusal_is_news(&format!("alias-{n}"), "docs"));
    }

    assert!(dirs.refused.lock().len() <= REFUSALS_KEPT);
}

#[test]
fn a_failed_open_is_news_once_for_a_reason_and_is_forgotten_on_demand() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();

    assert!(dirs.open_failed(tmp.path(), &damaged("bad header")));
    assert!(!dirs.open_failed(tmp.path(), &damaged("bad header")));
    assert!(
        dirs.open_failed(tmp.path(), &damaged("bad checksum")),
        "another reason"
    );
    dirs.failure(tmp.path()).expect("remembered").forget();

    assert!(dirs.failure(tmp.path()).is_none());
    assert!(
        dirs.open_failed(tmp.path(), &damaged("bad checksum")),
        "news again"
    );
}

/// A claim that is kept is that of a collection that opened: what was
/// remembered of an earlier failure of its directory no longer holds.
#[test]
fn a_kept_claim_forgets_the_failed_open_of_its_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();
    dirs.open_failed(tmp.path(), &damaged("bad header"));

    dirs.claim("docs", tmp.path(), |_| Ok(None))
        .unwrap()
        .unwrap()
        .keep();

    assert!(dirs.failure(tmp.path()).is_none());
}

/// What is remembered of a directory that is gone is dropped at the next
/// failure, and a directory made is nobody's failed open.
#[test]
fn a_failed_open_is_not_remembered_past_its_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let gone = tmp.path().join("gone");
    std::fs::create_dir(&gone).unwrap();
    let dirs = OpenDirs::default();
    dirs.open_failed(&gone, &damaged("bad header"));
    std::fs::remove_dir(&gone).unwrap();

    assert!(dirs.failure(&gone).is_none(), "no directory, no failure");
    dirs.open_failed(tmp.path(), &damaged("bad header"));
    assert_eq!(
        dirs.failed.lock().len(),
        1,
        "the one that is gone is dropped"
    );

    let made = dirs.make_and_claim("gone", &gone).unwrap();
    assert!(dirs.failure(&gone).is_none());
    drop(made);
}

/// The first name is that of the directory claimed: one put in place while the
/// question was asked is asked about in turn.
#[cfg(unix)]
#[test]
fn a_directory_replaced_while_its_first_name_is_looked_for_is_asked_about_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (at, next) = (tmp.path().join("at"), tmp.path().join("next"));
    std::fs::create_dir(&at).unwrap();
    std::fs::create_dir(&next).unwrap();
    let (first, second) = (dir_id(&at).unwrap(), dir_id(&next).unwrap());
    let asked = std::cell::RefCell::new(Vec::new());
    let dirs = OpenDirs::default();

    let claimed = dirs.claim("alias", &at, |id| {
        asked.borrow_mut().push(id.clone());
        if *id == first {
            std::fs::rename(&at, tmp.path().join("old"))?;
            std::fs::rename(&next, &at)?;
            return Ok(None);
        }
        Ok(Some("docs".to_string()))
    });

    assert_eq!(claimed.unwrap().unwrap_err(), "docs");
    assert_eq!(*asked.borrow(), [first, second]);
}

/// Other names go on while a first name is looked for: the data directory
/// may hold a link to a slow disk.
#[test]
fn a_first_name_is_looked_for_with_the_claims_unlocked() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();

    let claimed = dirs.claim("docs", tmp.path(), |_| {
        assert!(dirs.by_dir.try_lock().is_some(), "locked");
        Ok(None)
    });

    assert!(claimed.unwrap().is_ok());
}

/// A name that claims the directory while its first name is looked for holds
/// it: two claims would open the collection twice.
#[test]
fn a_directory_claimed_while_its_first_name_is_looked_for_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = OpenDirs::default();

    let claimed = dirs.claim("alias", tmp.path(), |_| {
        dirs.claim("docs", tmp.path(), |_| Ok(None))?
            .expect("free")
            .keep();
        Ok(None)
    });

    assert_eq!(claimed.unwrap().unwrap_err(), "docs");
}
