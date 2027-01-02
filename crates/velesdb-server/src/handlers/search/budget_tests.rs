use super::RequestBudget;
use std::time::Duration;
use velesdb_core::QueryLimits;

/// The timer of a search that asked for `asked_ms`, under the server's
/// `limit_ms`, once the gate has used `gate_ms`.
fn timer(asked_ms: Option<u64>, gate_ms: u64, limit_ms: u64) -> Option<u64> {
    let limits = QueryLimits::default().with_timeout_ms(limit_ms);
    let mut budget = RequestBudget::new(asked_ms);
    budget.used_ms = gate_ms;
    budget.search_timer_ms(&limits)
}

#[test]
fn a_budget_is_clamped_to_the_servers_limit() {
    assert_eq!(timer(None, 0, 1_000), Some(1_000), "none keeps the limit");
    assert_eq!(timer(Some(0), 0, 1_000), Some(1_000), "0 keeps the limit");
    assert_eq!(timer(Some(250), 0, 1_000), Some(250));
    assert_eq!(timer(Some(1_000), 0, 1_000), Some(1_000));
    assert_eq!(timer(Some(9_000), 0, 1_000), Some(1_000));
    assert_eq!(timer(Some(0), 0, 0), None, "neither has a limit");
    assert_eq!(timer(Some(9_000), 0, 0), Some(9_000));
}

#[test]
fn the_search_gets_what_the_gate_left() {
    assert_eq!(timer(Some(2_000), 1_800, 1_000), Some(200));
    assert_eq!(timer(Some(2_000), 300, 1_000), Some(1_000));
    assert_eq!(timer(Some(2_000), 300, 0), Some(1_700));
    // A budget the gate used up must not read as `0`, which is no timer.
    assert_eq!(timer(Some(100), 100, 1_000), Some(1));
    assert_eq!(timer(Some(100), 5_000, 0), Some(1));
}

/// The gate is asked in the time given, whatever the server's limit is, and
/// without end when none is given.
#[tokio::test]
async fn a_gate_that_never_answers_is_the_clients_timeout() {
    let refusal = RequestBudget::new(Some(20))
        .await_gate(std::future::pending::<velesdb_core::Result<()>>())
        .await
        .expect_err("test: a timeout");
    assert_eq!(refusal.code(), "VELES-027");
    assert!(refusal.is_caller_error(), "{refusal}");
    assert!(refusal.to_string().contains("20ms"), "{refusal}");
}

/// The wait for the gate comes off the search's time.
#[tokio::test]
async fn the_wait_for_the_gate_is_taken_off() {
    let slow = || async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        Ok(7)
    };
    let mut budget = RequestBudget::new(Some(60_000));
    assert_eq!(budget.await_gate(slow()).await.expect("test: answer"), 7);
    assert!(budget.used_ms >= 29, "{}", budget.used_ms);
    for asked_ms in [None, Some(0)] {
        let mut budget = RequestBudget::new(asked_ms);
        assert_eq!(budget.await_gate(slow()).await.expect("test: answer"), 7);
    }
}
