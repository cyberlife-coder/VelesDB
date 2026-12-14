//! Why a sparse index on disk could not be loaded, as far as it decides
//! what an open does next.
//!
//! An index that cannot be loaded must not be skipped: the collection
//! would open without it, the next upsert would append to its WAL and the
//! next flush publish a snapshot over its files — the index, and whatever
//! of it a repair could have read, gone without a word. Nor can every
//! failure be answered the same way:
//!
//! - [`LoadFault::Undecodable`]: the files are there and were read, and
//!   their bytes are not an index — a snapshot or a WAL entry that does
//!   not decode. No retry reads them better. The open moves the index's
//!   files aside whole, keeps them, and goes on without the index
//!   (`persistence::move_index_aside`).
//! - [`LoadFault::Missing`]: a file the manifest or the directory names is
//!   not there. That says nothing of the files that are: they may be a good
//!   index whose missing file a restore has yet to bring back. The open
//!   fails and leaves them, whatever quarantine files lie beside them. (A
//!   move aside that an earlier open began and did not finish is not found
//!   this way: it left a marker, and the open finishes it before it loads
//!   the index — `persistence::finish_interrupted_move`.)
//! - [`LoadFault::Failed`]: something the load had to do failed — a read, the
//!   cut of the WAL's unreadable tail, a compaction — or a file declares a
//!   format version this build does not read, which is a whole index to the
//!   build that wrote it. The open fails and leaves every file.
//!
//! In the two cases that fail the open, nothing is moved or changed: the
//! next upsert would append to its WAL and the next flush compact over its
//! snapshot.

use std::path::Path;

use crate::error::Error;

/// Why the load of a sparse index failed (module documentation).
#[derive(Debug)]
pub(crate) enum LoadFault {
    Undecodable(Error),
    Missing(Error),
    Failed(Error),
}

impl LoadFault {
    /// The fault of an I/O error on `file`: [`Missing`](Self::Missing) when
    /// the file is not there, [`Failed`](Self::Failed) otherwise.
    pub(super) fn io(what: &str, file: &Path, error: &std::io::Error) -> Self {
        let described =
            Error::SparseIndexError(format!("sparse index {what} {}: {error}", file.display()));
        if error.kind() == std::io::ErrorKind::NotFound {
            Self::Missing(described)
        } else {
            Self::Failed(described)
        }
    }

    /// Bytes that were read and are not what `what` should hold.
    pub(super) fn undecodable(what: &str, error: impl std::fmt::Display) -> Self {
        Self::Undecodable(Error::SparseIndexError(format!("{what}: {error}")))
    }

    /// A format version this build does not read.
    pub(super) fn unsupported(what: &str, version: impl std::fmt::Display) -> Self {
        Self::Failed(Error::SparseIndexError(format!(
            "unsupported {what}: {version}"
        )))
    }

    /// The error a caller that does not tell the faults apart returns.
    pub(crate) fn into_error(self) -> Error {
        match self {
            Self::Undecodable(error) | Self::Missing(error) | Self::Failed(error) => error,
        }
    }
}

impl From<LoadFault> for Error {
    fn from(fault: LoadFault) -> Self {
        fault.into_error()
    }
}
