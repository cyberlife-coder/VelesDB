//! `fallocate(2)`: the blocks of a range of a file, given or taken back.

use std::fs::File;
use std::io;
use std::os::unix::io::AsRawFd;

/// `fallocate(2)` on the `len` bytes of `file` from `offset`, made again
/// when a signal interrupts it.
///
/// # Errors
///
/// The refusal of the system, or a range that no file has.
pub(super) fn fallocate(file: &File, mode: i32, offset: u64, len: u64) -> io::Result<()> {
    let fd = file.as_raw_fd();
    let off_t = |bytes: u64| {
        let refused = |_| {
            let why = "an offset or a length does not fit in libc::off_t";
            io::Error::new(io::ErrorKind::InvalidInput, why)
        };
        libc::off_t::try_from(bytes).map_err(refused)
    };
    let (offset, len) = (off_t(offset)?, off_t(len)?);
    uninterrupted(|| {
        // SAFETY: `libc::fallocate` requires a valid fd and offsets.
        // - Condition 1: `fd` comes from `file.as_raw_fd()` on an open file handle.
        // - Condition 2: `offset`/`len` are caller-provided ranges for the same file.
        // SAFETY: Hole punching and block reservation are only exposed through this syscall on Linux.
        match unsafe { libc::fallocate(fd, mode, offset, len) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    })
}

/// Runs `call` again for as long as a signal interrupts it (`EINTR`): it
/// has then not done its work.
fn uninterrupted(mut call: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    loop {
        match call() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            done => return done,
        }
    }
}

#[cfg(test)]
#[path = "fallocate_tests.rs"]
mod tests;
