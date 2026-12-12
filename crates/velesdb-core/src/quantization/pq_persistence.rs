//! Persistence layer for Product Quantization codebooks and rotation matrices.
//!
//! Provides atomic file I/O using postcard serialization with crash-safe
//! write-then-rename semantics. Extracted from [`super::pq`] to isolate
//! the storage concern from the core PQ algorithm.

use crate::error::Error;
use crate::storage::atomic_write::atomic_write;
use serde::{Deserialize, Serialize};

use super::pq::ProductQuantizer;

/// Maximum accepted size of a persisted PQ artifact (codebook or rotation).
///
/// A valid codebook is `num_subspaces * num_centroids * subspace_dim` f32s
/// plus small metadata; with the trained bounds (`num_subspaces <= 64`,
/// `num_centroids <= u16::MAX`, `subspace_dim` modest) this stays well under
/// 256 MiB. The cap rejects absurd/hostile files before they are decoded into
/// a multi-gigabyte allocation. (Addresses the alloc-cap concern of #897.)
const MAX_PQ_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;

/// The file holding a whole serialized [`ProductQuantizer`].
const CODEBOOK_FILE: &str = "codebook.pq";

/// The standalone OPQ rotation file of [`ProductQuantizer::save_rotation`].
const ROTATION_FILE: &str = "rotation.opq";

/// Removes `dir/rotation.opq`; a directory without one is left as it is.
///
/// Best effort: nothing reads the file, so one that cannot be removed is
/// reported and left — it must not fail the save of the codebook that is
/// already in place.
fn remove_stale_rotation(dir: &std::path::Path) {
    let path = dir.join(ROTATION_FILE);
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(path = %path.display(), error = %e, "stale OPQ rotation file not removed");
        }
        _ => {}
    }
}

/// RF-2: Serializes `value` with postcard and atomically writes to `dir/filename`.
///
/// Delegates to the shared durable replacement primitive.
fn postcard_save_atomic<T: Serialize>(
    dir: &std::path::Path,
    filename: &str,
    value: &T,
    label: &str,
) -> Result<(), Error> {
    let data = postcard::to_allocvec(value).map_err(|e| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("failed to serialize {label}: {e}"),
        ))
    })?;
    let final_path = dir.join(filename);
    atomic_write(&final_path, &data).map_err(|e| {
        Error::Io(std::io::Error::new(
            e.kind(),
            format!("failed to write {label}: {e}"),
        ))
    })
}

/// RF-2: Loads and deserializes a postcard file from `dir/filename`.
///
/// Returns `Ok(None)` when the file does not exist.
fn postcard_load<T: for<'de> Deserialize<'de>>(
    dir: &std::path::Path,
    filename: &str,
    label: &str,
) -> Result<Option<T>, Error> {
    let path = dir.join(filename);
    if !path.exists() {
        return Ok(None);
    }
    let file_len = std::fs::metadata(&path)?.len();
    if file_len > MAX_PQ_ARTIFACT_BYTES {
        return Err(Error::IndexCorrupted(format!(
            "{label} file is {file_len} bytes, exceeds cap {MAX_PQ_ARTIFACT_BYTES}"
        )));
    }
    let data = std::fs::read(&path)?;
    let value: T = postcard::from_bytes(&data).map_err(|e| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("failed to deserialize {label}: {e}"),
        ))
    })?;
    Ok(Some(value))
}

/// Persistence methods for codebook and rotation matrix storage.
impl ProductQuantizer {
    /// Save trained codebook to `<dir>/codebook.pq` using postcard.
    /// Uses atomic write (write to .tmp, then rename).
    ///
    /// The file holds the whole quantizer, OPQ rotation included, so it is
    /// the only artifact [`Self::load_codebook`] needs. A `<dir>/rotation.opq`
    /// left beside it — written by an earlier version on every OPQ training —
    /// is removed once the codebook is in place: nothing reads it.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` if serialization or file I/O fails.
    pub fn save_codebook(&self, dir: &std::path::Path) -> Result<(), Error> {
        postcard_save_atomic(dir, CODEBOOK_FILE, self, "PQ codebook")?;
        remove_stale_rotation(dir);
        Ok(())
    }

    /// Load codebook from `<dir>/codebook.pq`. Returns `None` if file doesn't exist.
    ///
    /// The decoded quantizer is structurally validated ([`Self::validate_loaded`])
    /// before being returned, so a corrupt or tampered codebook is rejected here
    /// rather than producing out-of-bounds indexing during search.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` if deserialization or file I/O fails, or
    /// `Error::IndexCorrupted` if the decoded codebook/rotation is inconsistent
    /// or the file exceeds `MAX_PQ_ARTIFACT_BYTES`.
    pub fn load_codebook(dir: &std::path::Path) -> Result<Option<Self>, Error> {
        let Some(quantizer): Option<Self> = postcard_load(dir, CODEBOOK_FILE, "PQ codebook")?
        else {
            return Ok(None);
        };
        quantizer.validate_loaded()?;
        Ok(Some(quantizer))
    }

    /// Save OPQ rotation matrix to `<dir>/rotation.opq` using postcard.
    ///
    /// A standalone export: the engine neither writes nor reads this file.
    /// [`Self::save_codebook`] persists the rotation with the codebook, and
    /// removes a `rotation.opq` it finds beside it.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` if the rotation is `None`, serialization, or file I/O fails.
    pub fn save_rotation(&self, dir: &std::path::Path) -> Result<(), Error> {
        let rotation = self.rotation.as_ref().ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "no rotation matrix to save",
            ))
        })?;
        postcard_save_atomic(dir, ROTATION_FILE, rotation, "OPQ rotation")
    }

    /// Load OPQ rotation matrix from `<dir>/rotation.opq`. Returns `None` if file doesn't exist.
    ///
    /// Reads only what [`Self::save_rotation`] wrote. The rotation a
    /// collection searches with is the one in its codebook file
    /// ([`Self::load_codebook`]), which this file never overrides.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` if deserialization or file I/O fails.
    pub fn load_rotation(dir: &std::path::Path) -> Result<Option<Vec<f32>>, Error> {
        postcard_load(dir, ROTATION_FILE, "OPQ rotation")
    }
}
