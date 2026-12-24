use std::io;

use super::uninterrupted;

/// A signal that interrupts `fallocate` leaves its work undone: it is asked
/// again, and any other refusal is the answer.
#[test]
fn an_interrupted_call_is_made_again() {
    let mut answers = vec![libc::ENOSPC, libc::EINTR, libc::EINTR];
    let refused = uninterrupted(|| {
        let answer = answers.pop().expect("test: asked no more than answered");
        Err(io::Error::from_raw_os_error(answer))
    })
    .expect_err("the disk is full");
    assert_eq!(refused.raw_os_error(), Some(libc::ENOSPC));
    assert!(answers.is_empty(), "asked again after each signal");

    uninterrupted(|| Ok(())).expect("done at once");
}
