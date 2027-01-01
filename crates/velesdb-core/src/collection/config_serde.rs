//! Serde helpers for persisting collection-config fields with non-default
//! on-disk representations.
//!
//! [`hnsw_params`] saves the graph's parameters. [`duration_secs`] serializes
//! [`std::time::Duration`] as a whole number of seconds (`u64`). `serde`'s default `Duration` representation is a
//! `{ secs, nanos }` struct, which is verbose and couples the on-disk format
//! to an implementation detail. Persisting seconds keeps `config.json` human
//! readable and stable across `Duration` internals.
//!
//! Sub-second precision is intentionally dropped: every `Duration` carried by
//! [`AutoReindexConfig`](crate::collection::auto_reindex::AutoReindexConfig)
//! is a cooldown measured in whole seconds (default: one hour).
//!
//! # Usage
//!
//! ```ignore
//! use crate::collection::config_serde::duration_secs;
//!
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct Config {
//!     #[serde(with = "duration_secs")]
//!     cooldown: std::time::Duration,
//! }
//! ```

/// The parameters of a collection's graph, their `alpha` under the key
/// `link_alpha`.
///
/// Up to 8.x the key was `alpha`, and a larger value kept fewer links, the
/// reverse of today: what it says is not read, and those versions do not read
/// `link_alpha`.
pub mod hnsw_params {
    use crate::index::hnsw::HnswParams;
    use crate::quantization::StorageMode;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "HnswParams")]
    struct Saved {
        max_connections: usize,
        ef_construction: usize,
        max_elements: usize,
        #[serde(default)]
        storage_mode: StorageMode,
        #[serde(rename = "link_alpha", default = "default_alpha")]
        alpha: f32,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Params(#[serde(with = "Saved")] HnswParams);

    const fn default_alpha() -> f32 {
        crate::index::hnsw::native::DEFAULT_ALPHA
    }

    /// # Errors
    ///
    /// Those of `serializer`.
    pub fn serialize<S: Serializer>(
        params: &(impl Copy + Into<Option<HnswParams>>),
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let params: Option<HnswParams> = (*params).into();
        params.map(Params).serialize(serializer)
    }

    /// # Errors
    ///
    /// Those of `deserializer`, and a parameter that is missing or of another
    /// type.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<HnswParams>, D::Error> {
        let saved = Option::<Params>::deserialize(deserializer)?;
        Ok(saved.map(|Params(params)| params))
    }
}

/// Serde module persisting a [`Duration`](std::time::Duration) as `u64` seconds.
///
/// Use via `#[serde(with = "crate::collection::config_serde::duration_secs")]`.
pub mod duration_secs {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;

    /// Serializes the duration as its whole-seconds count.
    ///
    /// # Errors
    ///
    /// Returns `S::Error` if the serializer rejects the `u64` value.
    pub fn serialize<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(value.as_secs())
    }

    /// Deserializes a whole-seconds count into a [`Duration`].
    ///
    /// # Errors
    ///
    /// Returns `D::Error` if the input is not a non-negative integer.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        let secs = u64::deserialize(deserializer)?;
        Ok(Duration::from_secs(secs))
    }
}

#[cfg(test)]
#[path = "config_serde_tests.rs"]
mod config_serde_tests;
