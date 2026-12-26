//! A working context, or the list of a project's, whose payload cannot be
//! read is not one that was never saved: a list taken for absent was replaced
//! by one that holds the last saved session only.

use std::sync::atomic::{AtomicBool, Ordering};

use super::tests::delegate_untouched_store_methods;
use super::{working_id, MemoryService, Metadata};
use crate::context::{CompilePolicy, CompileRequest, ContextCompiler, WorkingContext};
use crate::embedder::HashEmbedder;
use crate::storage::{FactStore, NativeStore, RawListedFact};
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

fn save<S: FactStore>(memory: &MemoryService<HashEmbedder, S>, session: &str) {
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

/// A source that cannot be read answers no handle: the compile that hands its
/// handle out again stores it again.
#[test]
fn a_source_that_cannot_be_read_is_stored_again_by_its_next_compile() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let memory = MemoryService::open(dir.path(), HashEmbedder::new(8)).expect("test: store");
    let request: CompileRequest = serde_json::from_value(serde_json::json!({
        "query": "q",
        "fragments": [{ "content": "the text of the source" }],
        "token_budget": 1000,
    }))
    .expect("test: request");
    let compiler = ContextCompiler::new(CompilePolicy::default());
    let compile = || {
        let out = memory.compile_context(&compiler, &request);
        out.expect("test: compile").sources[0].handle.clone()
    };
    let handle = compile();
    damage(dir.path(), "the text of the source");
    memory
        .retrieve_context_source(&handle)
        .expect_err("test: damaged");

    assert_eq!(compile(), handle);

    let source = memory.retrieve_context_source(&handle);
    assert_eq!(
        source.expect("stored again").content,
        "the text of the source"
    );
}

/// Answers the first read of `late`'s payload once `armed` as it was before
/// that fact was saved: the save lands between that read and the next.
struct SavedMeanwhile {
    inner: NativeStore,
    late: u64,
    armed: AtomicBool,
}

impl FactStore for SavedMeanwhile {
    delegate_untouched_store_methods!();

    fn get(&self, id: u64) -> Result<Option<(String, Vec<f32>)>, MemoryError> {
        self.inner.get(id)
    }

    fn get_metadata_batch(&self, ids: &[u64]) -> Result<Vec<Option<Metadata>>, MemoryError> {
        let mut payloads = self.inner.get_metadata_batch(ids)?;
        if ids.contains(&self.late) && self.armed.swap(false, Ordering::SeqCst) {
            for (id, payload) in ids.iter().zip(&mut payloads) {
                payload.take_if(|_| *id == self.late);
            }
        }
        Ok(payloads)
    }

    fn list(
        &self,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<(Vec<RawListedFact>, Option<u64>), MemoryError> {
        self.inner.list(cursor, limit)
    }
}

#[test]
fn a_session_saved_while_it_is_loaded_is_not_one_that_cannot_be_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let store = SavedMeanwhile {
        inner: NativeStore::open(dir.path(), 8).expect("test: store"),
        late: working_id("veles", "alpha"),
        armed: AtomicBool::new(false),
    };
    let memory = MemoryService::with_store(store, HashEmbedder::new(8));
    save(&memory, "alpha");
    memory.store.armed.store(true, Ordering::SeqCst);

    let loaded = memory.load_working_context("veles", "alpha");

    assert!(!memory.store.armed.load(Ordering::SeqCst), "test: read");
    assert!(loaded.expect("a healthy fact").is_some());
}
