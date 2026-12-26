//! A working context, or the list of a project's, whose payload cannot be
//! read is not one that was never saved: a list taken for absent was replaced
//! by one that holds the last saved session only.

use super::MemoryService;
use crate::context::WorkingContext;
use crate::embedder::HashEmbedder;
use crate::unread_fact_tests::damage;
use crate::MemoryError;

/// Sessions "alpha" and "beta" of project "veles".
fn two_sessions() -> (tempfile::TempDir, MemoryService<HashEmbedder>) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let memory = MemoryService::open(dir.path(), HashEmbedder::new(8)).expect("test: store");
    for session in ["alpha", "beta"] {
        save(&memory, session);
    }
    (dir, memory)
}

fn save(memory: &MemoryService<HashEmbedder>, session: &str) {
    let working = WorkingContext {
        goal: Some(format!("the goal of {session}")),
        ..WorkingContext::default()
    };
    memory
        .save_working_context("veles", session, &working)
        .expect("test: save");
}

fn sessions(memory: &MemoryService<HashEmbedder>) -> Vec<String> {
    let mut sessions: Vec<_> = memory
        .list_working_contexts("veles")
        .expect("test: list")
        .into_iter()
        .map(|entry| entry.session)
        .collect();
    sessions.sort();
    sessions
}

fn is_corrupt<T: std::fmt::Debug>(answer: Result<T, MemoryError>) {
    match answer {
        Err(MemoryError::WorkingContextCodec { .. }) => {}
        other => panic!("test: not told that it is there and cannot be read: {other:?}"),
    }
}

#[test]
fn a_list_that_cannot_be_read_is_rebuilt_whole_by_the_next_save() {
    let (dir, memory) = two_sessions();
    // The list written last is the one that names both.
    damage_last_list(&dir);

    is_corrupt(memory.list_working_contexts("veles"));
    save(&memory, "gamma");

    assert_eq!(sessions(&memory), ["alpha", "beta", "gamma"]);
}

#[test]
fn a_session_that_cannot_be_read_is_not_one_never_saved() {
    let (dir, memory) = two_sessions();
    damage(dir.path(), "the goal of alpha");

    is_corrupt(memory.load_working_context("veles", "alpha"));
    let other = memory.load_working_context("veles", "delta");
    assert!(other.expect("test: never saved").is_none());
    save(&memory, "gamma");

    assert_eq!(sessions(&memory), ["alpha", "beta", "gamma"]);
}

/// Damages the list of the project's sessions as it was last written: the
/// only payload whose text is one, its quotes escaped.
fn damage_last_list(dir: &tempfile::TempDir) {
    damage(dir.path(), r#"\"session\":\"beta\""#);
}
