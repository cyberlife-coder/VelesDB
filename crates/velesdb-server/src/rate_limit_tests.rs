use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::{routing::get, Router};
use tower::ServiceExt;

use super::*;
use crate::client_address::TrustedProxies;

/// A router that lets each client send two requests at once.
fn limited(client: ClientAddress) -> Router {
    let config = build_rate_limit_config(2, client).expect("config should build");
    let routes = Router::new().route("/", get(|| async {}));
    routes.layer(GovernorLayer::new(config))
}

/// The answer to a request of `peer` that says it is for `client`.
async fn answer(app: &Router, peer: [u8; 4], client: &str) -> StatusCode {
    let request = Request::get("/")
        .header("x-forwarded-for", client)
        .header("x-real-ip", client)
        .header("forwarded", format!("for={client}"))
        .extension(ConnectInfo(SocketAddr::from((peer, 4711))))
        .body(Body::empty())
        .expect("test: a request");
    let answer = app.clone().oneshot(request).await;
    answer.expect("test: an answer").status()
}

/// A new name at each request gave a full bucket at each request.
#[tokio::test]
async fn a_client_does_not_escape_its_limit_by_another_name() {
    let app = limited(ClientAddress::default());
    let mut refused = 0;
    for name in 0..20 {
        let name = format!("198.51.100.{name}");
        let status = answer(&app, [203, 0, 113, 9], &name).await;
        refused += usize::from(status == StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(refused > 0, "20 requests at once, 2 allowed");
}

#[tokio::test]
async fn the_clients_of_a_declared_proxy_have_a_limit_each() {
    let proxies = TrustedProxies::parse(&["10.0.0.1"]).expect("test: a proxy");
    let app = limited(ClientAddress::behind(proxies));
    for name in 0..20 {
        let name = format!("198.51.100.{name}");
        let status = answer(&app, [10, 0, 0, 1], &name).await;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
}

#[test]
fn test_build_rate_limit_config_succeeds() {
    let config = build_rate_limit_config(100, ClientAddress::default());
    assert!(
        config.is_ok(),
        "governor config should build with burst=100"
    );
}

#[test]
fn test_build_rate_limit_config_burst_one() {
    let config = build_rate_limit_config(1, ClientAddress::default());
    assert!(config.is_ok(), "governor config should build with burst=1");
}

#[test]
fn test_build_rate_limit_config_refuses_zero() {
    assert!(build_rate_limit_config(0, ClientAddress::default()).is_err());
}

#[test]
fn test_refill_interval_is_one_request_share_of_a_second() {
    assert_eq!(refill_interval(1), Some(Duration::from_secs(1)));
    assert_eq!(refill_interval(100), Some(Duration::from_millis(10)));
    assert_eq!(refill_interval(0), None);
    // Rounds to zero nanoseconds; the builder needs a non-zero interval.
    assert_eq!(refill_interval(u32::MAX), Some(Duration::from_nanos(1)));
    assert!(build_rate_limit_config(u32::MAX, ClientAddress::default()).is_ok());
}

/// An emptied bucket gives requests back at `burst` per second.
///
/// `per_second(burst)` set the interval to `burst` seconds per request: at the
/// default of 100, a client that had spent its 100 requests was allowed one
/// more every 100 seconds. The wait below is a lower bound only — a slow
/// machine waits longer and still finds the request given back — so load
/// cannot fail it.
#[test]
fn test_emptied_bucket_refills_at_the_configured_rate() {
    const BURST: u32 = 20; // one request back every 50 ms
    let config =
        build_rate_limit_config(BURST, ClientAddress::default()).expect("config should build");
    let limiter = config.limiter();
    let key = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    let admitted = (0..BURST * 2)
        .filter(|_| limiter.check_key(&key).is_ok())
        .count();
    assert!(
        admitted >= BURST as usize && admitted < (BURST * 2) as usize,
        "the bucket holds {BURST} and must run dry, admitted {admitted}"
    );

    std::thread::sleep(Duration::from_millis(200));
    assert!(
        limiter.check_key(&key).is_ok(),
        "a request must be given back within 4 refill intervals"
    );
}
