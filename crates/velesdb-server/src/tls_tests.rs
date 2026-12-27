use super::*;

#[test]
fn test_load_tls_config_missing_cert_file() {
    match load_tls_config("/nonexistent/cert.pem", "/nonexistent/key.pem") {
        Err(e) => assert!(e.to_string().contains("cert")),
        Ok(_) => panic!("should fail for missing files"),
    }
}

#[test]
fn test_load_tls_config_empty_cert_file() {
    let dir = tempfile::tempdir().unwrap();
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, "").unwrap();
    std::fs::write(&key_path, "").unwrap();

    match load_tls_config(&cert_path.to_string_lossy(), &key_path.to_string_lossy()) {
        Err(e) => assert!(e.to_string().contains("no certificates")),
        Ok(_) => panic!("should fail for empty cert"),
    }
}

#[test]
fn test_load_tls_config_invalid_pem() {
    let dir = tempfile::tempdir().unwrap();
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, "not a real cert").unwrap();
    std::fs::write(&key_path, "not a real key").unwrap();

    assert!(
        load_tls_config(&cert_path.to_string_lossy(), &key_path.to_string_lossy(),).is_err(),
        "should fail for invalid PEM"
    );
}

/// A server given a valid certificate and its key answers a client that
/// trusts it.
#[tokio::test]
async fn a_client_that_trusts_the_certificate_is_served() {
    let made = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, made.cert.pem()).unwrap();
    std::fs::write(&key_path, made.signing_key.serialize_pem()).unwrap();

    let acceptor =
        load_tls_config(&cert_path.to_string_lossy(), &key_path.to_string_lossy()).unwrap();

    let mut trusted = rustls::RootCertStore::empty();
    trusted.add(made.cert.der().clone()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(trusted)
        .with_no_client_auth();
    let (near, far) = tokio::io::duplex(4096);
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    let (served, connected) = tokio::join!(
        acceptor.accept(far),
        connector.connect("localhost".try_into().unwrap(), near)
    );
    served.expect("the server's side of the handshake");
    connected.expect("the client's side of the handshake");
}
