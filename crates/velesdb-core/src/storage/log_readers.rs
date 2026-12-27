//! Who reads a store's log from outside the store: one record per log file,
//! for the process, shared by the log and every cursor over it.
//!
//! A consumer of a log — a [`LogWalCursor`](super::wal_cursor_reader::LogWalCursor)
//! over `payloads.log`, or one a store registered for `vectors.wal` — keeps
//! positions in it. A record it read must not leave the log, or its
//! position names the middle of another record. So:
//!
//! - while a consumer is registered, the log takes nothing accepted back by
//!   a cut ([`AppendLog::cut_last`](super::append_log::AppendLog::cut_last)):
//!   what undoes a refused write is written behind it. The question and the
//!   cut are one step ([`LogReaders::unless_read`]): a consumer registers
//!   before it or after it;
//! - a cursor reads up to where the accepted records end
//!   ([`LogReaders::accepted`]): the bytes behind may be those of a write the
//!   log is about to refuse and cut off.
//!
//! A cursor of another process is not known here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::wal_cursor::WalWatermarkRegistry;
use crate::index::dir_life::canonical;

/// See the module documentation.
#[derive(Debug)]
pub(super) struct LogReaders {
    consumers: WalWatermarkRegistry,
    open: parking_lot::Mutex<Open>,
}

/// The log as its stores have it open.
#[derive(Debug)]
struct Open {
    /// How many do: a handle kept after its collection was opened again keeps
    /// one, whose drop closes the log for itself alone.
    stores: usize,
    /// Where the accepted records of the log end; past any file while no
    /// store has it open, and all it holds is what a store left there.
    accepted: u64,
}

/// No store has the log open.
const NOT_OPEN: u64 = u64::MAX;

/// The readers of every log in use, by its path in its canonical directory.
/// An entry goes once nothing holds it but this map.
static READERS: parking_lot::Mutex<BTreeMap<PathBuf, Arc<LogReaders>>> =
    parking_lot::Mutex::new(BTreeMap::new());

/// The readers of the log at `log`, whatever its directory is called; of
/// the path as given while the directory is not there.
pub(super) fn readers_of(log: &Path) -> Arc<LogReaders> {
    let key = match (log.parent(), log.file_name()) {
        (Some(dir), Some(name)) => canonical(dir).join(name),
        _ => log.to_path_buf(),
    };
    let mut all = READERS.lock();
    all.retain(|_, readers| Arc::strong_count(readers) > 1);
    let readers = Arc::clone(all.entry(key).or_insert_with(|| {
        Arc::new(LogReaders {
            consumers: WalWatermarkRegistry::new(),
            open: parking_lot::Mutex::new(Open {
                stores: 0,
                accepted: NOT_OPEN,
            }),
        })
    }));
    drop(all);
    readers
}

impl LogReaders {
    /// The consumers registered, and what each still needs.
    pub(super) fn consumers(&self) -> &WalWatermarkRegistry {
        &self.consumers
    }

    /// Runs `cut` unless a consumer is registered, and lets none register
    /// until it returns.
    pub(super) fn unless_read<T>(&self, cut: impl FnOnce() -> T) -> Option<T> {
        self.consumers.while_none(cut)
    }

    /// Where the accepted records end: nothing behind it is to be read.
    pub(super) fn accepted(&self) -> u64 {
        self.open.lock().accepted
    }

    /// A store opened the log, whose records end at `end`.
    pub(super) fn opened(&self, end: u64) {
        let mut open = self.open.lock();
        open.stores += 1;
        open.accepted = end;
    }

    /// The accepted records of the open log end at `end`.
    pub(super) fn accept(&self, end: u64) {
        self.open.lock().accepted = end;
    }

    /// A store closed the log.
    pub(super) fn closed(&self) {
        let mut open = self.open.lock();
        open.stores -= 1;
        if open.stores == 0 {
            open.accepted = NOT_OPEN;
        }
    }
}

#[cfg(test)]
#[path = "log_readers_tests.rs"]
mod tests;
