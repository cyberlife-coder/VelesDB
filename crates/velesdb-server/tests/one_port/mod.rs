//! A port for each real server the tests of one binary start side by side.
//!
//! A port is found free by listening on it for a moment. A process started
//! meanwhile by another test holds a copy of that listener until its own
//! program runs: the port then accepted connections nobody would answer, and
//! the test took them for its server. So no process is started while a port is
//! looked for. Nor is one port given to two tests: the client of one read the
//! certificate of the other's server.

use std::io;
use std::net::TcpListener;
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard, PoisonError};

static GIVEN: Mutex<Vec<u16>> = Mutex::new(Vec::new());

fn given() -> MutexGuard<'static, Vec<u16>> {
    GIVEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A port no process listens on, given to no other test of this binary.
#[must_use]
pub fn free_port() -> u16 {
    let mut given = given();
    loop {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test: a free port");
        let port = listener.local_addr().expect("test: its address").port();
        if !given.contains(&port) {
            given.push(port);
            return port;
        }
    }
}

/// Starts `command`. The lock is let go once its program runs, which is when
/// `spawn` returns.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let _no_port_is_looked_for = given();
    command.spawn()
}
