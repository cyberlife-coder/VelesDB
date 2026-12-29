//! One collection directory under two names — a link beside it — and a
//! collection directory that is itself a link: what is opened, what is
//! refused, and what a delete removes.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::sync::Arc;

use super::open_hooks::{counted, reset_counts, run_once_at, At, Counted};
use super::Database;
use crate::distance::DistanceMetric;
use crate::error::Error;

fn create(db: &Database, name: &str) -> crate::Result<()> {
    db.create_vector_collection(name, 2, DistanceMetric::Cosine)
}

/// A data directory with the collection `docs` and a link `alias` to its
/// directory.
fn data_with_docs_and_alias() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "docs").expect("test: collection");
    drop(db);
    symlink(dir.path().join("docs"), dir.path().join("alias")).expect("test: link");
    dir
}

/// Two names that lead to one directory are one collection: it is loaded
/// once, under the directory's own name, whatever order the entries are
/// listed in.
#[test]
fn a_directory_and_a_link_to_it_are_loaded_once_under_the_name_of_the_directory() {
    let dir = data_with_docs_and_alias();

    let db = Database::open(dir.path()).expect("test: database");

    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
}

/// A getter of the other name does not open the directory a second time —
/// two handles over one set of files — and says why once, not at every
/// call.
#[test]
fn a_getter_of_a_link_to_an_open_collection_is_refused_and_logged_once() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");
    reset_counts();

    for _ in 0..3 {
        assert!(db.get_any_collection("alias").is_none());
    }

    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
    assert_eq!(
        counted(Counted::RefusalsLogged),
        1,
        "once for the name and its holder"
    );
}

/// A directory that cannot be looked at is not one that is not there: the
/// getter has no way to answer an error, and logs it, once.
#[cfg(unix)]
#[test]
fn a_getter_of_a_directory_that_cannot_be_looked_at_says_so_once() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");
    let around = dir.path().join("around");
    std::os::unix::fs::symlink(&around, &around).expect("test: a link to itself");
    reset_counts();

    for _ in 0..3 {
        assert!(db.get_any_collection("around").is_none());
        assert!(db.get_any_collection("nowhere").is_none());
    }

    assert_eq!(counted(Counted::RefusalsLogged), 1);
}

/// A getter of a name that leads nowhere yet, and the create that makes
/// the directory it leads to in between: the directory is the create's,
/// and stays claimed for it once the getter is done.
#[test]
fn a_directory_made_while_a_getter_of_another_name_looks_stays_the_creates() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    symlink(dir.path().join("docs"), dir.path().join("alias")).expect("test: dangling link");
    let other = Arc::clone(&db);
    let _hook = run_once_at(At::Claiming, move || {
        std::thread::spawn(move || create(&other, "docs"))
            .join()
            .expect("test: the create's thread")
            .expect("the create");
    });

    let through_the_link = db.get_any_collection("alias");

    assert!(through_the_link.is_none(), "open as 'docs'");
    assert!(db.get_any_collection("alias").is_none(), "and still");
    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
}

/// A create under a name whose path is a link is refused: something is
/// there.
#[test]
fn a_create_over_a_link_finds_the_name_taken() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");

    let created = create(&db, "alias");

    assert!(
        matches!(&created, Err(Error::CollectionExists(_))),
        "{created:?}"
    );
}

/// Deleted by its second name, the collection would go from under the first.
#[test]
fn a_delete_of_a_link_to_an_open_collection_is_refused_naming_it() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");

    let refused = db.delete_collection("alias").expect_err("refused");

    assert!(
        matches!(&refused, Error::CollectionUnopenable { reason, .. } if reason.contains("'docs'")),
        "{refused:?}"
    );
    assert!(std::fs::symlink_metadata(dir.path().join("alias")).is_ok());
    assert!(db.get_vector_collection("docs").is_some(), "still open");
}

/// A database open over an empty data directory in which `docs`, a
/// collection, and the link `alias` to it are put afterwards.
fn docs_and_alias_put_in_a_running_database() -> (tempfile::TempDir, Database) {
    let made = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    std::fs::rename(made.path().join("docs"), dir.path().join("docs")).expect("test: move");
    symlink(dir.path().join("docs"), dir.path().join("alias")).expect("test: link");
    (dir, db)
}

fn assert_second_name_of(refused: &Error, first: &str) {
    let named = format!("that of collection '{first}'");
    assert!(
        matches!(refused, Error::CollectionUnopenable { reason, .. } if reason.contains(&named)),
        "{refused:?}"
    );
}

/// Whoever asked for what before, `alias` is a second name: deleted by it, a
/// collection nobody had asked for yet would go from under its first.
#[test]
fn a_delete_of_a_link_to_a_collection_never_asked_for_is_refused_naming_it() {
    let (dir, db) = docs_and_alias_put_in_a_running_database();

    let refused = db.delete_collection("alias").expect_err("refused");

    assert_second_name_of(&refused, "docs");
    assert!(std::fs::symlink_metadata(dir.path().join("alias")).is_ok());
    assert!(db.get_vector_collection("docs").is_some(), "still there");
}

/// Asked for first, a second name does not become the collection's: the
/// first name would be refused from then on.
#[test]
fn a_getter_of_a_link_does_not_take_the_collection_from_its_first_name() {
    let (_dir, db) = docs_and_alias_put_in_a_running_database();

    assert!(db.get_any_collection("alias").is_none());

    assert!(db.get_any_collection("docs").is_some());
    db.delete_collection("docs").expect("deleted by its name");
}

/// A collection that does not open is not another one by its second name.
#[test]
fn a_link_to_a_collection_that_cannot_be_opened_is_its_second_name_still() {
    let (dir, db) = docs_and_alias_put_in_a_running_database();
    super::failed_open_tests::break_the_collection(&dir.path().join("docs"));

    assert_second_name_of(&db.delete_collection("alias").expect_err("refused"), "docs");

    assert!(dir.path().join("docs").join("config.json").exists());
}

/// Of two links to one directory elsewhere, the first by name is the
/// collection.
#[test]
fn of_two_links_to_a_directory_elsewhere_the_first_by_name_is_the_collection() {
    let (made, dir) = (
        data_with_docs_and_alias(),
        tempfile::tempdir().expect("test: tempdir"),
    );
    let db = Database::open(dir.path()).expect("test: database");
    for name in ["b", "a"] {
        symlink(made.path().join("docs"), dir.path().join(name)).expect("test: link");
    }

    assert_second_name_of(&db.delete_collection("b").expect_err("refused"), "a");

    assert!(made.path().join("docs").exists(), "nothing removed");
    db.delete_collection("a")
        .expect("deleted by its first name");
}

/// A directory whose own name no collection can have is known by the link to
/// it, though both are in the data directory.
#[test]
fn a_link_to_a_directory_of_an_invalid_name_is_the_collection() {
    let made = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    std::fs::rename(made.path().join("docs"), dir.path().join("my docs")).expect("test: move");
    symlink(dir.path().join("my docs"), dir.path().join("docs")).expect("test: link");

    assert!(db.get_any_collection("docs").is_some());
}

/// A directory renamed by hand while its collection is open is no link: what
/// the refusal advises must not lose it.
#[test]
fn the_refusal_does_not_call_a_directory_renamed_by_hand_a_link() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");
    std::fs::rename(dir.path().join("docs"), dir.path().join("moved")).expect("test: rename");

    let refused = db.delete_collection("moved").expect_err("refused");

    assert_second_name_of(&refused, "docs");
    assert!(
        refused.to_string().contains("If 'moved' is a link"),
        "{refused}"
    );
    assert!(dir.path().join("moved/config.json").exists());
}

/// The log is where a getter's `None` is explained: at error level, with the
/// path.
#[test]
fn a_refused_getter_logs_an_error_naming_the_path() {
    let (dir, db) = docs_and_alias_put_in_a_running_database();

    let (found, logged) =
        crate::test_fixtures::fixtures::capture_warns(|| db.get_any_collection("alias"));

    assert!(found.is_none());
    let path = db.data_dir().join("alias").display().to_string();
    assert!(
        logged
            .iter()
            .any(|line| line.contains("level=ERROR") && line.contains(&path)),
        "{logged:?} in {}",
        dir.path().display()
    );
}

/// A collection whose directory is a link — to another disk — is deleted
/// like any other: the directory the link leads to, then the link.
#[test]
fn a_delete_of_a_collection_behind_a_link_removes_the_directory_and_the_link() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "docs").expect("test: collection");
    drop(db);
    let target = elsewhere.path().join("docs-data");
    std::fs::rename(dir.path().join("docs"), &target).expect("test: move");
    symlink(&target, dir.path().join("docs")).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    assert!(db.get_vector_collection("docs").is_some(), "test: open");

    db.delete_collection("docs").expect("the delete");

    assert!(!target.exists(), "the collection's files are removed");
    assert!(
        std::fs::symlink_metadata(dir.path().join("docs")).is_err(),
        "and so is the link"
    );
    create(&db, "docs").expect("the name is free");
}

/// A link given another target by hand, from one version of a collection to
/// the next, while both are open: a delete by it would remove the next one.
#[test]
fn a_delete_of_a_link_led_to_another_collection_since_it_was_opened_is_refused() {
    let elsewhere = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let link = dir.path().join("current");
    symlink(elsewhere.path().join("docs"), &link).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "next").expect("test: collection");
    std::fs::remove_file(&link).expect("test: the old link");
    symlink(dir.path().join("next"), &link).expect("test: the new link");

    let refused = db.delete_collection("current").expect_err("refused");

    assert_second_name_of(&refused, "next");
    assert!(dir.path().join("next/config.json").exists());
    assert!(elsewhere.path().join("docs").join("config.json").exists());
    assert!(db.get_any_collection("current").is_some(), "still open");
}

/// The same with the next one put there by hand, open under no name.
#[test]
fn a_delete_of_a_link_led_to_a_collection_nobody_opened_is_refused() {
    let (elsewhere, made) = (data_with_docs_and_alias(), data_with_docs_and_alias());
    let dir = tempfile::tempdir().expect("test: tempdir");
    let link = dir.path().join("current");
    symlink(elsewhere.path().join("docs"), &link).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    std::fs::rename(made.path().join("docs"), dir.path().join("next")).expect("test: move");
    std::fs::remove_file(&link).expect("test: the old link");
    symlink(dir.path().join("next"), &link).expect("test: the new link");

    let refused = db.delete_collection("current").expect_err("refused");

    assert_second_name_of(&refused, "next");
    assert!(db.get_any_collection("next").is_some());
}

/// Two names can lead to one directory with no link between them: another
/// spelling where the file system folds case, a second mount. What the
/// directory is says so, not its path.
#[test]
fn a_name_that_is_no_link_is_a_second_name_by_the_identity_of_its_directory() {
    let (dir, db) = docs_and_alias_put_in_a_running_database();
    let id = super::open_dirs::dir_id(&dir.path().join("docs")).expect("test: identity");

    let first = |name| db.first_name(name, &id).expect("test: the data directory");

    assert_eq!(first("DOCS").as_deref(), Some("docs"));
    assert_eq!(first("docs"), None);
}

/// The data directory moved, and a link left in its place, while the database
/// runs: `docs` is in it still, and `alias` its second name.
#[test]
fn the_first_name_stays_when_the_data_directory_is_moved_behind_a_link() {
    let root = tempfile::tempdir().expect("test: tempdir");
    let (data, moved) = (root.path().join("data"), root.path().join("moved"));
    let db = Database::open(&data).expect("test: database");
    std::fs::rename(&data, &moved).expect("test: move");
    symlink(&moved, &data).expect("test: link");
    let made = data_with_docs_and_alias();
    std::fs::rename(made.path().join("docs"), moved.join("docs")).expect("test: move");
    symlink(moved.join("docs"), moved.join("alias")).expect("test: link");

    assert_second_name_of(&db.delete_collection("alias").expect_err("refused"), "docs");

    assert!(db.get_any_collection("docs").is_some());
}

/// Moved in while a getter of a link to it is on its way, a collection stays
/// that of its first name.
#[test]
fn a_directory_moved_in_while_a_getter_of_a_link_to_it_looks_keeps_its_first_name() {
    let made = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    symlink(dir.path().join("docs"), dir.path().join("alias")).expect("test: dangling link");
    let (from, to) = (made.path().join("docs"), dir.path().join("docs"));
    let _hook = run_once_at(At::Claiming, move || {
        std::fs::rename(&from, &to).expect("test: move");
    });

    assert!(db.get_any_collection("alias").is_none());

    assert!(db.get_any_collection("docs").is_some());
}

/// A link no collection can be called by is no name of the directory.
#[test]
fn a_link_of_an_invalid_name_does_not_take_a_directory_elsewhere() {
    let made = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    for name in ["a b", "docs"] {
        symlink(made.path().join("docs"), dir.path().join(name)).expect("test: link");
    }

    assert!(db.get_any_collection("docs").is_some());
}

/// Loaded again on a database in use, the first name is the one loaded, and
/// a link to a collection that does not open does not open it either.
#[test]
fn a_load_opens_a_directory_under_its_first_name_only() {
    let (dir, db) = docs_and_alias_put_in_a_running_database();
    db.load_collections().expect("the load");
    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
    drop(db);
    super::failed_open_tests::break_the_collection(&dir.path().join("docs"));

    let (db, logged) = crate::test_fixtures::fixtures::capture_warns(|| {
        Database::open(dir.path()).expect("test: database")
    });

    assert!(db.list_collections().is_empty());
    let left = |line: &&String| line.contains("that of collection 'docs'");
    assert_eq!(
        logged.iter().filter(left).count(),
        1,
        "'alias' is left as the second name, not tried: {logged:?}"
    );
}

/// Two open collections whose directories were exchanged by hand: each is
/// that of the name it is under, and goes with it.
#[test]
fn collections_exchanged_by_hand_are_deleted_by_the_name_they_are_under() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let at = |name: &str| dir.path().join(name);
    for name in ["blue", "green"] {
        create(&db, name).expect("test: collection");
    }
    for (from, to) in [("blue", "aside"), ("green", "blue"), ("aside", "green")] {
        std::fs::rename(at(from), at(to)).expect("test: move");
    }

    db.delete_collection("blue").expect("the first delete");

    assert!(!at("blue").exists());
    assert!(at("green/config.json").exists());
    db.delete_collection("green").expect("the second delete");
    assert!(!at("green").exists());
}

/// A directory that is no link can be another collection's: a mount of it, or
/// a name of another case. Here the claim is given to a link, which leads
/// there as they would: the delete is refused for as long as it does.
#[test]
fn a_delete_of_a_directory_another_open_name_leads_to_is_refused() {
    let (dir, db) = docs_and_alias_put_in_a_running_database();
    assert!(db.get_any_collection("docs").is_some());
    let docs = dir.path().join("docs");
    db.open_dirs.release("docs");
    let alias = db.open_dirs.claim("alias", &docs, |_| Ok(None));
    alias.expect("test: a look").expect("test: free").keep();

    let refused = db.delete_collection("docs").expect_err("refused");

    assert_second_name_of(&refused, "alias");
    assert!(docs.join("config.json").exists());
    let alias = dir.path().join("alias");
    std::fs::remove_file(&alias).expect("test: the link");
    symlink(&alias, &alias).expect("test: a link to itself");
    let refused = db
        .delete_collection("docs")
        .expect_err("'alias' may lead there");
    assert!(matches!(refused, Error::Io(_)), "{refused:?}");
    assert!(docs.join("config.json").exists());
    std::fs::remove_file(&alias).expect("test: the link");
    db.delete_collection("docs").expect("deleted");
    assert!(!docs.exists());
}

/// A link given the directory of an open collection whose own link is gone
/// since: the collection is still open, and its rows are there only. Deleted
/// by its own name, it lets the other go.
#[test]
fn a_delete_by_a_link_led_to_an_open_collection_is_refused_though_its_name_is_gone() {
    let elsewhere = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (near, far) = (dir.path().join("near"), dir.path().join("far"));
    symlink(elsewhere.path().join("docs"), &near).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "far").expect("test: collection");
    std::fs::remove_dir_all(&far).expect("test: far");
    std::fs::rename(&near, &far).expect("test: the link moved");

    let refused = db.delete_collection("far").expect_err("refused");

    assert_second_name_of(&refused, "near");
    assert!(elsewhere.path().join("docs").join("config.json").exists());
    for name in ["near", "far"] {
        db.delete_collection(name).expect("deleted");
    }
}

/// Nothing is left to refuse a delete for once the directory is gone.
#[test]
fn a_collection_whose_directory_is_gone_is_deleted() {
    let elsewhere = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    symlink(elsewhere.path().join("docs"), dir.path().join("far")).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "near").expect("test: collection");
    std::fs::remove_dir_all(elsewhere.path().join("docs")).expect("test: far");
    std::fs::remove_dir_all(dir.path().join("near")).expect("test: near");

    for name in ["far", "near"] {
        db.delete_collection(name).expect("deleted");
    }

    assert!(db.list_collections().is_empty());
}

/// A link that cannot be followed may lead to another collection for all the
/// delete knows. The error names the collection, not its path.
#[test]
fn a_delete_by_a_link_that_cannot_be_followed_is_refused_naming_the_collection() {
    let elsewhere = data_with_docs_and_alias();
    let dir = tempfile::tempdir().expect("test: tempdir");
    let link = dir.path().join("far");
    symlink(elsewhere.path().join("docs"), &link).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    std::fs::remove_file(&link).expect("test: the link");
    symlink(&link, &link).expect("test: a link to itself");

    let refused = db.delete_collection("far").expect_err("refused");

    let message = refused.to_string();
    assert!(message.contains("collection 'far'"), "{message}");
    assert!(
        !message.contains(&*dir.path().to_string_lossy()),
        "{message}"
    );
    assert!(db.get_any_collection("far").is_some(), "still open");
}

/// A directory put in place since the load read the first names is not known to
/// it: its first name is looked for.
#[test]
fn a_load_looks_for_the_first_name_of_a_directory_it_did_not_know() {
    let (_dir, db) = docs_and_alias_put_in_a_running_database();
    let known = std::collections::HashMap::new();

    assert!(!db.load_collection("alias", &known), "left to 'docs'");
    assert!(db.load_collection("docs", &known));
}

/// With no list of the data directory, a directory is that of its name: refused,
/// a sound collection would be taken for a damaged one and moved aside.
#[test]
fn a_directory_is_that_of_its_name_when_the_data_directory_cannot_be_read() {
    let root = tempfile::tempdir().expect("test: tempdir");
    let data = root.path().join("data");
    let db = Database::open(&data).expect("test: database");
    create(&db, "docs").expect("test: collection");
    let id = super::open_dirs::dir_id(&data.join("docs")).expect("test: identity");
    std::fs::rename(&data, root.path().join("away")).expect("test: move");

    assert_eq!(db.first_name("docs", &id).expect("no error"), None);
}

/// A link is not known to be the first name of a directory when the data
/// directory cannot be listed. Root lists it whatever its mode: nothing is
/// shown then.
#[test]
fn a_link_has_no_first_name_when_the_data_directory_cannot_be_listed() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, db) = docs_and_alias_put_in_a_running_database();
    let mode = |mode| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode));
    let id = super::open_dirs::dir_id(&dir.path().join("docs")).expect("test: identity");
    mode(0o300).expect("test: mode");
    let as_root = std::fs::read_dir(dir.path()).is_ok();

    let (alias, docs) = (db.first_name("alias", &id), db.first_name("docs", &id));

    mode(0o700).expect("test: mode");
    assert!(as_root || alias.is_err(), "{alias:?}");
    assert_eq!(docs.expect("the name of a directory"), None);
}
