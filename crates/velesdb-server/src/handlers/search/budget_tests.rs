use super::RequestBudget;
use std::time::Duration;

/// A budget of `asked_ms`, `spent_ms` after its request started.
fn after(asked_ms: Option<u64>, spent_ms: u64) -> RequestBudget {
    let mut budget = RequestBudget::start(asked_ms);
    budget.started -= Duration::from_millis(spent_ms);
    budget
}

#[test]
fn a_request_without_a_budget_leaves_the_search_its_limit() {
    for asked in [None, Some(0)] {
        assert_eq!(after(asked, 5_000).search_timer_ms(Some(700)), Some(700));
        assert_eq!(after(asked, 5_000).search_timer_ms(None), None);
    }
}

#[test]
fn the_search_gets_what_the_gate_left() {
    let left = after(Some(60_000), 20_000)
        .search_timer_ms(Some(60_000))
        .expect("test: a timer");
    assert!((30_000..=40_000).contains(&left), "{left}");
    // The collection's limit is tighter than what is left.
    assert_eq!(
        after(Some(60_000), 20_000).search_timer_ms(Some(500)),
        Some(500)
    );
}

/// A budget the gate used up must not read as `0`, which is no timer.
#[test]
fn a_spent_budget_still_times_the_search() {
    assert_eq!(after(Some(100), 5_000).search_timer_ms(Some(100)), Some(1));
}

/// The gate's answer is taken when it is there, even with no time left.
#[tokio::test]
async fn an_answer_already_there_is_not_a_timeout() {
    let answer = after(Some(100), 5_000).await_gate(async { Ok(7) }).await;
    assert_eq!(answer.expect("test: an answer"), 7);
}

#[tokio::test]
async fn a_gate_that_never_answers_is_the_clients_timeout() {
    let budget = RequestBudget::start(Some(20));
    let answer = budget
        .await_gate(std::future::pending::<velesdb_core::Result<()>>())
        .await;
    let refusal = answer.expect_err("test: a timeout");
    assert_eq!(refusal.code(), "VELES-027");
    assert!(refusal.is_caller_error(), "{refusal}");
    assert!(refusal.to_string().contains("20ms"), "{refusal}");
}
