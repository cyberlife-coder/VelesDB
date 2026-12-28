use super::*;

fn asked_at_the_next_open(dir: &tempfile::TempDir) -> bool {
    IndexRecheck::of(dir.path()).expect("test: open").is_asked()
}

#[test]
fn a_request_stays_until_it_is_answered() {
    let dir = tempfile::tempdir().expect("test: directory");
    let recheck = IndexRecheck::of(dir.path()).expect("test: open");
    assert!(!recheck.is_asked());

    let request = recheck.ask().expect("test: ask");
    assert!(asked_at_the_next_open(&dir));

    recheck.answered(&request);
    assert!(!asked_at_the_next_open(&dir));
}

/// A save that started before a compaction ends after it.
#[test]
fn an_answer_leaves_the_request_made_since() {
    let dir = tempfile::tempdir().expect("test: directory");
    let recheck = IndexRecheck::of(dir.path()).expect("test: open");
    let save = recheck.ask().expect("test: ask");
    let compaction = recheck.ask().expect("test: ask");

    recheck.answered(&save);
    assert!(asked_at_the_next_open(&dir));

    recheck.answered(&compaction);
    assert!(!asked_at_the_next_open(&dir));
}

#[test]
fn an_open_answers_the_request_of_a_process_that_stopped() {
    let dir = tempfile::tempdir().expect("test: directory");
    let stopped = IndexRecheck::of(dir.path()).expect("test: open");
    let _never_answered = stopped.ask().expect("test: ask");

    let opened = IndexRecheck::of(dir.path()).expect("test: open");
    assert!(opened.is_asked());
    opened.answered(&opened.last());
    assert!(!asked_at_the_next_open(&dir));
}

#[test]
fn a_directory_that_is_gone_refuses_the_request() {
    let dir = tempfile::tempdir().expect("test: directory");
    let recheck = IndexRecheck::of(dir.path()).expect("test: open");
    std::fs::remove_dir_all(dir.path()).expect("test: remove");

    assert!(recheck.ask().is_err());
    assert!(!dir.path().exists());
}

/// Two saves at once: the second to ask waits for the end of the first.
#[test]
fn a_save_begins_once_the_one_before_is_done() {
    let dir = tempfile::tempdir().expect("test: directory");
    let recheck = IndexRecheck::of(dir.path()).expect("test: open");
    let first = recheck.begin_save().expect("test: first");
    let ended = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let second = scope.spawn(|| {
            let second = recheck.begin_save().expect("test: second");
            assert!(ended.load(std::sync::atomic::Ordering::SeqCst));
            second.holds_what_is_stored();
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(asked_at_the_next_open(&dir));
        ended.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(first);
        second.join().expect("test: the second save");
    });
    assert!(!asked_at_the_next_open(&dir));
}

/// A directory of that name cannot be removed as a file, whoever asks.
#[test]
fn a_request_that_cannot_be_removed_stays() {
    let dir = tempfile::tempdir().expect("test: directory");
    std::fs::create_dir(dir.path().join(FILE)).expect("test: not a file");
    let recheck = IndexRecheck::of(dir.path()).expect("test: open");

    recheck.answered(&recheck.last());
    assert!(recheck.is_asked());
}
