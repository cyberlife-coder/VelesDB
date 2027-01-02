use axum::body::Body;

use super::*;

fn proxies(entries: &[&str]) -> ClientAddress {
    ClientAddress::behind(TrustedProxies::parse(entries).expect("test: proxies"))
}

/// What a request of `peer` with these `X-Forwarded-For` lines counts as.
fn key(of: &ClientAddress, peer: &str, lines: &[&str]) -> String {
    let mut request = Request::builder();
    for line in lines {
        request = request.header("X-Forwarded-For", *line);
    }
    let peer = SocketAddr::new(peer.parse().expect("test: an address"), 4711);
    let request = request.extension(ConnectInfo(peer));
    let request = request.body(Body::empty()).expect("test: a request");
    of.extract(&request).expect("test: a key").to_string()
}

/// A client that changed the header at each request was never limited.
#[test]
fn a_header_nobody_vouches_for_is_not_read() {
    let none = ClientAddress::default();
    for header in ["1.1.1.1", "2.2.2.2", "127.0.0.1", "::1"] {
        assert_eq!(key(&none, "203.0.113.9", &[header]), "203.0.113.9");
        let elsewhere = proxies(&["10.0.0.0/8"]);
        assert_eq!(key(&elsewhere, "203.0.113.9", &[header]), "203.0.113.9");
    }
}

#[test]
fn a_proxy_says_who_its_client_is() {
    let of = proxies(&["10.0.0.0/8", "::1"]);
    for peer in ["10.1.2.3", "::ffff:10.1.2.3", "::1"] {
        assert_eq!(key(&of, peer, &["203.0.113.9"]), "203.0.113.9");
    }
    for form in ["203.0.113.9:4711", " 203.0.113.9 ", "::ffff:203.0.113.9"] {
        assert_eq!(key(&of, "10.1.2.3", &[form]), "203.0.113.9", "{form}");
    }
    for form in ["2001:db8::7", "[2001:db8::7]", "[2001:db8::7]:4711"] {
        assert_eq!(key(&of, "10.1.2.3", &[form]), "2001:db8::", "{form}");
    }
}

/// The client writes the start of the list, the proxies its end.
#[test]
fn what_the_client_wrote_before_its_proxies_is_not_read() {
    let of = proxies(&["10.0.0.0/8"]);
    let client = "203.0.113.9";
    assert_eq!(key(&of, "10.0.0.1", &["6.6.6.6, 203.0.113.9"]), client);
    assert_eq!(
        key(&of, "10.0.0.1", &["6.6.6.6, 203.0.113.9, 10.0.0.2"]),
        client
    );
    // One list over several lines.
    assert_eq!(
        key(&of, "10.0.0.1", &["6.6.6.6", "203.0.113.9", "10.0.0.2"]),
        client
    );
    // A client that names a proxy's address gains nothing.
    assert_eq!(key(&of, "10.0.0.1", &["10.0.0.7, 203.0.113.9"]), client);
}

/// What cannot be read, or is not there, counts against the proxy.
#[test]
fn a_proxy_that_names_no_client_is_counted() {
    let of = proxies(&["10.0.0.0/8"]);
    for lines in [
        &[][..],
        &[""][..],
        &["unknown"][..],
        &["6.6.6.6, unknown"][..],
        &["6.6.6.6,"][..],
        &["6.6.6.6, 10.0.0.300"][..],
    ] {
        assert_eq!(key(&of, "10.0.0.1", lines), "10.0.0.1", "{lines:?}");
    }
    assert_eq!(
        key(&of, "10.0.0.1", &["6.6.6.6, unknown, 10.0.0.2"]),
        "10.0.0.2"
    );
    // Every hop is a proxy: the furthest one asked.
    assert_eq!(key(&of, "10.0.0.1", &["10.0.0.9, 10.0.0.2"]), "10.0.0.9");
}

#[test]
fn an_ipv6_client_is_counted_by_its_network() {
    let none = ClientAddress::default();
    let of = |peer| key(&none, peer, &[]);
    assert_eq!(of("2001:db8:1:2::1"), of("2001:db8:1:2:ffff::9"));
    assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
    assert_ne!(of("203.0.113.9"), of("203.0.113.8"));
    assert_eq!(of("::ffff:203.0.113.9"), of("203.0.113.9"));
}

#[test]
fn an_entry_is_an_address_or_a_network() {
    for good in ["10.0.0.5", "10.0.0.0/8", "::1", "fd00::/8", "0.0.0.0/0"] {
        assert!(TrustedProxies::parse(&[good]).is_ok(), "{good}");
    }
    for bad in [
        "",
        "proxy",
        "10.0.0.5:80",
        "10.0.0.0/33",
        "[::1]",
        "*",
        "::ffff:10.0.0.0/8",
    ] {
        let refused = TrustedProxies::parse(&["::1", bad]);
        let refused = refused.expect_err("test: no address").to_string();
        assert!(refused.contains(&format!("'{bad}'")), "{refused}");
    }
    let mapped = TrustedProxies::parse(&["::ffff:10.0.0.0/104"]).expect("test: IPv4");
    assert!(mapped.contains("10.9.9.9".parse().expect("test: an address")));
}
