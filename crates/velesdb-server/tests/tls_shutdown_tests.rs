//! What a stop does to the clients of an HTTPS server, on the real binary:
//! one that waits is let go at once, one whose request is in progress is
//! answered. The write-ahead logs are flushed after that, so a client that
//! held the stop would leave them to whoever kills the process first.

#![cfg(all(unix, feature = "persistence"))]

use rustls::{
    pki_types::CertificateDer, ClientConfig, ClientConnection, RootCertStore, StreamOwned,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// How long the server may wait for its clients (`--shutdown-timeout-secs`
/// has no flag: this is its default).
const DRAIN: Duration = Duration::from_secs(30);
const START: Duration = Duration::from_secs(60);

type TlsClient = BufReader<StreamOwned<ClientConnection, TcpStream>>;

/// An HTTPS server on a port of its own, killed when dropped.
struct Server {
    child: Child,
    port: u16,
    certificate: CertificateDer<'static>,
    _home: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start() -> Self {
        let home = TempDir::new().expect("tempdir");
        let certificate = write_certificate(home.path());
        let port = free_port();
        let child = Command::new(env!("CARGO_BIN_EXE_velesdb-server"))
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["--tls-cert", "cert.pem", "--tls-key", "key.pem"])
            .args(["--data-dir", "data"])
            .current_dir(home.path())
            .env("HOME", home.path())
            .env("VELESDB_NO_UPDATE_CHECK", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn velesdb-server");
        let server = Self {
            child,
            port,
            certificate,
            _home: home,
        };
        server.wait_until_it_listens();
        server
    }

    fn wait_until_it_listens(&self) {
        let deadline = Instant::now() + START;
        while TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < deadline, "the server never listened");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn tcp(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        stream.set_read_timeout(Some(DRAIN)).expect("read timeout");
        stream
    }

    fn https(&self) -> TlsClient {
        let mut trusted = RootCertStore::empty();
        trusted.add(self.certificate.clone()).expect("root");
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_root_certificates(trusted)
            .with_no_client_auth();
        let name = "localhost".try_into().expect("name");
        let tls = ClientConnection::new(Arc::new(config), name).expect("client");
        BufReader::new(StreamOwned::new(tls, self.tcp()))
    }

    fn terminate(&self) {
        let sent = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .expect("kill");
        assert!(sent.success());
    }

    /// How the server ended, within half of the time it may wait for clients.
    fn ended(&mut self) -> ExitStatus {
        let deadline = Instant::now() + DRAIN / 2;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status;
            }
            assert!(Instant::now() < deadline, "the client holds the stop");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn write_certificate(dir: &Path) -> CertificateDer<'static> {
    let made = rcgen::generate_simple_self_signed(["localhost".to_string()]).expect("certificate");
    std::fs::write(dir.join("cert.pem"), made.cert.pem()).expect("cert.pem");
    std::fs::write(dir.join("key.pem"), made.signing_key.serialize_pem()).expect("key.pem");
    made.cert.der().clone()
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

fn send(client: &mut TlsClient, bytes: &str) {
    let stream = client.get_mut();
    stream.write_all(bytes.as_bytes()).expect("write");
    stream.flush().expect("flush");
}

/// The status line of the next answer; its headers and body are read too.
fn answer(client: &mut TlsClient) -> String {
    let mut status = String::new();
    client.read_line(&mut status).expect("status line");
    let mut length = 0;
    loop {
        let mut header = String::new();
        client.read_line(&mut header).expect("header");
        if header.trim_end().is_empty() {
            break;
        }
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().expect("length");
        }
    }
    client.read_exact(&mut vec![0; length]).expect("body");
    status
}

#[test]
fn a_client_that_keeps_its_connection_does_not_hold_the_stop() {
    let mut server = Server::start();
    let mut client = server.https();
    send(
        &mut client,
        "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(answer(&mut client).contains("200"));

    server.terminate();
    assert!(server.ended().success());
}

#[test]
fn a_client_that_never_completes_its_handshake_does_not_hold_the_stop() {
    let mut server = Server::start();
    let _silent = server.tcp();
    // Accepted in order: once this one is served, the silent one is held.
    let mut other = server.https();
    send(
        &mut other,
        "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(answer(&mut other).contains("200"));

    server.terminate();
    assert!(server.ended().success());
}

#[test]
fn a_request_in_progress_is_answered_before_the_stop() {
    let mut server = Server::start();
    let mut client = server.https();
    let body = r#"{"name":"docs","dimension":4,"metric":"cosine"}"#;
    let (sent, kept) = body.split_at(10);
    let head = format!(
        "POST /v1/collections HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Expect: 100-continue\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    send(&mut client, &head);
    assert!(answer(&mut client).contains("100"), "the body is awaited");
    send(&mut client, sent);

    server.terminate();
    let port = server.port;
    let deadline = Instant::now() + DRAIN / 2;
    while TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(Instant::now() < deadline, "the server still accepts");
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&mut client, kept);

    assert!(answer(&mut client).contains("201"));
    assert!(server.ended().success());
}
