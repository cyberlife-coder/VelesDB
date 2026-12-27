//! Tests for the guard a test hook is armed through, and for the slot a
//! hook module keeps one in.

use std::cell::Cell;
use std::rc::Rc;

use super::{Armed, Slot};

/// A slot as a hook module keeps one, and the closure that empties it.
fn slot() -> (Rc<Cell<bool>>, impl FnOnce() -> bool + 'static) {
    let armed = Rc::new(Cell::new(true));
    let emptied = Rc::clone(&armed);
    (armed, move || emptied.replace(false))
}

#[test]
fn a_guard_dropped_disarms_its_hook() {
    let (armed, disarm) = slot();
    drop(Armed::optional("an event that need not happen", disarm));
    assert!(!armed.get(), "the slot is empty once the guard is gone");
}

#[test]
fn a_required_hook_that_was_reached_drops_quietly() {
    let (armed, disarm) = slot();
    let guard = Armed::required("a point the operation reaches", disarm);
    armed.set(false);
    drop(guard);
}

#[test]
#[should_panic(expected = "test hook never reached: a point no operation reaches")]
fn a_required_hook_never_reached_fails_the_test() {
    let (_armed, disarm) = slot();
    drop(Armed::required("a point no operation reaches", disarm));
}

#[test]
fn a_required_hook_never_reached_does_not_panic_twice() {
    let outcome = std::panic::catch_unwind(|| {
        let (_armed, disarm) = slot();
        let _guard = Armed::required("a point no operation reaches", disarm);
        panic!("the test's own failure");
    });
    let message = outcome.expect_err("the closure panics");
    assert_eq!(
        message.downcast_ref::<&str>().copied(),
        Some("the test's own failure"),
        "the test keeps its own message"
    );
}

thread_local! {
    static FAULT: Slot<&'static str> = const { Slot::new() };
}

#[test]
fn a_slot_hands_its_hook_to_the_operation_that_reaches_it() {
    let _armed = Slot::required(&FAULT, "a fault the operation meets", "fail");

    assert_eq!(
        FAULT.with(|slot| slot.take_if(|fault| *fault == "other")),
        None
    );
    assert_eq!(FAULT.with(|slot| slot.read(|fault| *fault)), Some("fail"));
    assert_eq!(FAULT.with(Slot::take), Some("fail"));
    assert_eq!(FAULT.with(Slot::take), None, "once");
}

#[test]
#[should_panic(expected = "test hook never reached: a fault no operation meets")]
fn a_required_slot_never_reached_fails_the_test() {
    drop(Slot::required(&FAULT, "a fault no operation meets", "fail"));
}

/// Arming a slot that is armed would replace the first hook, and the first
/// guard would take the slot the operation emptied for its own being
/// reached.
#[test]
fn arming_an_armed_slot_fails_the_test() {
    let outcome = std::panic::catch_unwind(|| {
        let _first = Slot::optional(&FAULT, "the first fault", "first");
        let _second = Slot::optional(&FAULT, "the second fault", "second");
    });

    let message = outcome.expect_err("the second arming panics");
    assert_eq!(
        message.downcast_ref::<String>().map(String::as_str),
        Some("test hook armed twice: the second fault")
    );
    assert_eq!(FAULT.with(Slot::take), None, "and the first is disarmed");
}

/// A guard disarms the hook it armed and no other: one dropped after its
/// hook was reached leaves a hook armed since where it is.
#[test]
fn a_guard_leaves_a_hook_armed_after_its_own_was_reached() {
    let first = Slot::required(&FAULT, "the first fault", "first");
    assert_eq!(FAULT.with(Slot::take), Some("first"));
    let second = Slot::optional(&FAULT, "the second fault", "second");

    drop(first);

    assert_eq!(FAULT.with(|slot| slot.read(|fault| *fault)), Some("second"));
    drop(second);
    assert_eq!(FAULT.with(Slot::take), None);
}

#[test]
fn a_slot_steps_its_hook_down_and_lends_it_out() {
    thread_local! {
        static COUNTDOWN: Slot<usize> = const { Slot::new() };
    }
    let _armed = Slot::optional(&COUNTDOWN, "a fault that counts down", 1);

    COUNTDOWN.with(|slot| slot.lend(|left| *left += 1));
    assert_eq!(COUNTDOWN.with(|slot| slot.read(|left| *left)), Some(2));
    COUNTDOWN.with(|slot| slot.step(|left| left.checked_sub(1).filter(|left| *left > 0)));
    assert_eq!(COUNTDOWN.with(|slot| slot.read(|left| *left)), Some(1));
    COUNTDOWN.with(|slot| slot.step(|left| left.checked_sub(1).filter(|left| *left > 0)));
    assert_eq!(COUNTDOWN.with(|slot| slot.read(|left| *left)), None);
}
