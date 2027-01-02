//! `TRAIN QUANTIZER` statement execution (PQ, OPQ, `RaBitQ`, SQ8).

use crate::index::hnsw::native::TraversalCodec;
use crate::observer::WriteOperation;
use crate::{Error, Result, SearchResult, StorageMode};

use super::read_authorization::GateDecisions;
use super::Database;

impl Database {
    /// Executes a `TRAIN QUANTIZER` statement.
    ///
    /// Trains a PQ/OPQ/RaBitQ codebook on the collection's vectors, stores the
    /// resulting quantizer, updates storage mode, and persists the codebook to disk.
    /// It changes how the collection stores its vectors: the observer is asked
    /// for an `ALTER`, first. How many vectors it was trained on is told to a
    /// caller who may read every row ([`Self::readable_unscoped`]).
    ///
    /// # Lock Ordering
    ///
    /// Vectors are extracted under `vector_storage` read lock, which is released
    /// before acquiring `pq_quantizer` write lock (respects canonical lock order).
    ///
    /// # Errors
    ///
    /// - The observer's refusal.
    /// - `Error::CollectionNotFound` if the target collection does not exist.
    /// - `Error::InvalidQuantizerConfig` for invalid params (unknown `WITH` key,
    ///   m=0, dim%m!=0, already trained).
    /// - `Error::TrainingFailed` if the underlying training algorithm errors.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(super) fn execute_train(
        &self,
        stmt: &crate::velesql::TrainStatement,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        self.authorize_write(WriteOperation::ALTER, &stmt.collection)?;
        let readable = self.readable_unscoped(&stmt.collection, decisions)?;
        let (mut trained, vectors) = self.train_collection(stmt)?;
        if readable {
            trained["training_vectors"] = vectors.into();
        }
        Ok(train_result_response(trained))
    }

    /// Trains what the statement says, and returns what the quantizer is and
    /// how many vectors it was trained on.
    fn train_collection(
        &self,
        stmt: &crate::velesql::TrainStatement,
    ) -> Result<(serde_json::Value, usize)> {
        let collection = self.resolve_train_collection(stmt)?;
        // The codebook, the quantizer and the config are written by path:
        // held for the whole training, the collection's directory is its own.
        let _alive = collection.alive()?;
        let dim = collection.config().dimension;
        let params = TrainParams::checked(stmt, dim)?;
        Self::check_already_trained(&collection, params.force)?;
        let vectors = Self::extract_training_vectors(&collection, params.sample_limit)?;
        let count = vectors.len();
        let trained = Self::train(&collection, vectors, &params, dim)?;
        Ok((trained, count))
    }

    /// Trains the quantizer the statement names on `vectors`, and returns what
    /// it is.
    fn train(
        collection: &crate::collection::Collection,
        vectors: Vec<Vec<f32>>,
        params: &TrainParams,
        dim: usize,
    ) -> Result<serde_json::Value> {
        match params.train_type.as_str() {
            "pq" => Self::train_pq(collection, &vectors, params),
            "opq" => Self::train_opq(collection, &vectors, params),
            "rabitq" => Self::train_rabitq(collection, vectors, dim),
            "sq8" => Self::train_sq8(collection, vectors, dim),
            other => Err(Error::InvalidQuantizerConfig(format!(
                "unknown quantizer type: '{other}'. Supported: pq, opq, rabitq, sq8"
            ))),
        }
    }

    /// Normalizes training vectors in place for cosine collections.
    ///
    /// The traversal backends encode the prepared (stored) vector form,
    /// which for cosine engines is unit-normalized — so the quantizer must
    /// be trained on the same form, or its centroid/ranges would describe a
    /// space no stored code lives in. A no-op for every other metric.
    fn normalize_training_for_cosine(
        collection: &crate::collection::Collection,
        vectors: &mut [Vec<f32>],
    ) {
        if collection.config().metric == crate::DistanceMetric::Cosine {
            for vector in vectors.iter_mut() {
                crate::simd_native::normalize_inplace_native(vector);
            }
        }
    }

    /// Resolves the collection referenced by a TRAIN statement.
    ///
    /// Uses `resolve_writable_collection` for call-site clarity (training is
    /// a write-path operation); it resolves the same collections as
    /// `resolve_collection`. The actual "no vectors" guard for metadata-only
    /// collections lives in `extract_training_vectors`, which filters out
    /// points with an empty vector before training.
    fn resolve_train_collection(
        &self,
        stmt: &crate::velesql::TrainStatement,
    ) -> Result<crate::collection::Collection> {
        self.resolve_writable_collection(&stmt.collection)
    }

    /// Checks if a quantizer is already trained, returning an error unless `force` is set.
    fn check_already_trained(
        collection: &crate::collection::Collection,
        force: bool,
    ) -> Result<()> {
        let already_trained = collection.pq_quantizer_read().is_some();
        if already_trained && !force {
            return Err(Error::InvalidQuantizerConfig(
                "Quantizer already trained. Use force=true to retrain.".into(),
            ));
        }
        Ok(())
    }

    /// Extracts vectors from the collection for training, with optional sampling.
    fn extract_training_vectors(
        collection: &crate::collection::Collection,
        sample_limit: Option<usize>,
    ) -> Result<Vec<Vec<f32>>> {
        // `all_point_ids`, not `all_ids`: the latter enumerates the payload
        // store and documents that "points inserted with `None` payload may
        // not appear". A collection used for pure vector search carries no
        // payloads at all, so training saw an empty corpus and every
        // `TRAIN QUANTIZER` on it — pq, opq, rabitq, sq8 — failed with "no
        // vectors available for training" while the collection held its full
        // count. `all_point_ids` lists the collection's rows — every vector
        // of a vector collection, every node of a graph — and the `is_empty`
        // filter below drops the rows without a vector it also brings in.
        let all_ids = collection.all_point_ids();
        // get_raw: PQ training only consumes vectors; TTL-expired points are
        // still valid training samples and must not shrink the corpus.
        let points = collection.get_raw(&all_ids);
        let mut vectors: Vec<Vec<f32>> = points
            .into_iter()
            .flatten()
            .filter(|p| !p.vector.is_empty())
            .map(|p| p.vector)
            .collect();

        if let Some(limit) = sample_limit {
            if vectors.len() > limit {
                vectors.truncate(limit);
            }
        }

        if vectors.is_empty() {
            return Err(Error::TrainingFailed(
                "no vectors available for training".into(),
            ));
        }
        Ok(vectors)
    }

    /// Trains a standard Product Quantizer and persists it.
    fn train_pq(
        collection: &crate::collection::Collection,
        vectors: &[Vec<f32>],
        params: &TrainParams,
    ) -> Result<serde_json::Value> {
        let pq = crate::quantization::ProductQuantizer::train(vectors, params.m, params.k)
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        let codebook_size = pq.codebook.num_subspaces * pq.codebook.num_centroids;

        pq.save_codebook(collection.data_path())
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        *collection.pq_quantizer_write() = Some(pq);

        Self::finalize_pq_config(
            collection,
            StorageMode::ProductQuantization,
            params.oversampling,
        )?;

        Ok(serde_json::json!({
            "status": "trained",
            "type": "pq",
            "m": params.m,
            "k": params.k,
            "codebook_size": codebook_size
        }))
    }

    /// Trains an Optimized Product Quantizer (with rotation) and persists it.
    ///
    /// OPQ keeps its codes in a rotated basis and rescoring rotates the query
    /// to match, so training is rejected on metrics an orthogonal transform
    /// does not preserve — see [`crate::DistanceMetric::is_rotation_invariant`].
    /// Without this, `TRAIN QUANTIZER ... TYPE opq` on a Hamming or Jaccard
    /// collection succeeded and every later rescore measured the metric in a
    /// space where it means nothing.
    fn train_opq(
        collection: &crate::collection::Collection,
        vectors: &[Vec<f32>],
        params: &TrainParams,
    ) -> Result<serde_json::Value> {
        let metric = collection.config().metric;
        if !metric.is_rotation_invariant() {
            return Err(Error::InvalidQuantizerConfig(format!(
                "OPQ rotates vectors into another basis, which does not preserve {metric:?}; \
                 train plain PQ instead, or use a cosine/euclidean/dot-product collection"
            )));
        }

        let pq = crate::quantization::train_opq(vectors, params.m, params.k, true, 10)
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        let codebook_size = pq.codebook.num_subspaces * pq.codebook.num_centroids;

        // The codebook file carries the rotation.
        pq.save_codebook(collection.data_path())
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        *collection.pq_quantizer_write() = Some(pq);

        Self::finalize_pq_config(
            collection,
            StorageMode::ProductQuantization,
            params.oversampling,
        )?;

        Ok(serde_json::json!({
            "status": "trained",
            "type": "opq",
            "m": params.m,
            "k": params.k,
            "codebook_size": codebook_size
        }))
    }

    /// Trains a `RaBitQ` quantizer, persists it, and installs it into the
    /// live index when the collection's HNSW backend is `RaBitQ`.
    ///
    /// For collections created with another storage mode the backend is
    /// Standard: training still persists `rabitq.idx` and flips the config
    /// below, and the wiring takes effect at the next open (the open path
    /// rebuilds the backend from the storage mode and reloads `rabitq.idx`).
    fn train_rabitq(
        collection: &crate::collection::Collection,
        mut vectors: Vec<Vec<f32>>,
        dim: usize,
    ) -> Result<serde_json::Value> {
        Self::normalize_training_for_cosine(collection, &mut vectors);
        let rbq = crate::quantization::RaBitQIndex::train(&vectors, 42)
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        rbq.save(collection.data_path())
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        // Live install: re-encodes the collection's vectors (O(n·d)) so
        // RaBitQ traversal activates without a restart.
        let installed = collection
            .install_rabitq_quantizer(std::sync::Arc::new(rbq))
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;
        if !installed {
            tracing::debug!(
                "RaBitQ trained on a Standard-backend collection; takes effect at next open"
            );
        }

        // RaBitQ uses default oversampling of 4.
        Self::finalize_pq_config(collection, StorageMode::RaBitQ, 4)?;

        Ok(serde_json::json!({
            "status": "trained",
            "type": "rabitq",
            "dimension": dim
        }))
    }

    /// Trains an SQ8 scalar quantizer, persists it to `sq8.idx`, and installs
    /// it into the live index when the collection's HNSW backend is SQ8 —
    /// mirror of [`Self::train_rabitq`].
    ///
    /// The int8 traversal distance is L2 over codes, so training is rejected
    /// on metrics whose ordering it cannot preserve (everything except
    /// Euclidean and Cosine — see `Sq8Codec::supports_metric`). For cosine
    /// collections the index stores unit-normalized vectors, so the quantizer
    /// trains on the same normalized form.
    fn train_sq8(
        collection: &crate::collection::Collection,
        mut vectors: Vec<Vec<f32>>,
        dim: usize,
    ) -> Result<serde_json::Value> {
        let metric = collection.config().metric;
        if !crate::index::hnsw::native::Sq8Codec::supports_metric(metric) {
            return Err(Error::InvalidQuantizerConfig(format!(
                "SQ8 traversal supports euclidean and cosine metrics, not {metric:?}"
            )));
        }
        Self::normalize_training_for_cosine(collection, &mut vectors);

        let refs: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
        let quantizer = crate::index::hnsw::native::ScalarQuantizer::train(&refs)
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        quantizer
            .save(collection.data_path())
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;

        // Live install: re-encodes the collection's vectors (O(n·d)) so SQ8
        // traversal activates without a restart.
        let installed = collection
            .install_sq8_quantizer(std::sync::Arc::new(quantizer))
            .map_err(|e| Error::TrainingFailed(e.to_string()))?;
        if !installed {
            tracing::debug!(
                "SQ8 trained on a non-SQ8-backend collection; takes effect at next open"
            );
        }

        Self::finalize_pq_config(collection, StorageMode::SQ8, 4)?;

        Ok(serde_json::json!({
            "status": "trained",
            "type": "sq8",
            "dimension": dim
        }))
    }

    /// Updates storage mode and oversampling in config, then persists it.
    fn finalize_pq_config(
        collection: &crate::collection::Collection,
        mode: StorageMode,
        oversampling: u32,
    ) -> Result<()> {
        {
            let mut cfg = collection.config_write();
            cfg.storage_mode = mode;
            cfg.pq_rescore_oversampling = Some(oversampling);
        }
        collection.save_config()
    }
}

/// Wraps a JSON metadata value into a single-element `SearchResult` vector.
fn train_result_response(metadata: serde_json::Value) -> Vec<SearchResult> {
    vec![SearchResult::new(
        crate::Point::metadata_only(0, metadata),
        0.0,
    )]
}

/// The `WITH` keys a TRAIN QUANTIZER statement understands, in the order the
/// refusal lists them. `from_statement` reads exactly these and refuses any
/// other, so a misspelt or invented key cannot silently fall back to a default.
const TRAIN_PARAM_KEYS: [&str; 6] = ["m", "k", "type", "oversampling", "sample", "force"];

/// Parsed parameters for a TRAIN QUANTIZER statement.
struct TrainParams {
    m: usize,
    k: usize,
    train_type: String,
    oversampling: u32,
    sample_limit: Option<usize>,
    force: bool,
}

impl TrainParams {
    /// The training parameters of a `TrainStatement`, checked against the
    /// dimension of the collection it trains.
    ///
    /// # Errors
    ///
    /// `Error::InvalidQuantizerConfig` for a parameter no training takes, and
    /// when a key is not in
    /// [`TRAIN_PARAM_KEYS`] — `opq=true` used to train plain PQ and report
    /// success, because the key was never read.
    fn checked(stmt: &crate::velesql::TrainStatement, dim: usize) -> Result<Self> {
        let params = Self::from_statement(stmt)?;
        params.validate_basic()?;
        params.validate_dimension(dim)?;
        Ok(params)
    }

    /// Reads the parameters, whose values are not checked.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn from_statement(stmt: &crate::velesql::TrainStatement) -> Result<Self> {
        use crate::velesql::WithValue;

        Self::reject_unknown_keys(stmt)?;

        let m = stmt
            .params
            .get("m")
            .and_then(WithValue::as_integer)
            .map_or(0_usize, |v| v.max(0) as usize);
        let k = stmt
            .params
            .get("k")
            .and_then(WithValue::as_integer)
            .map_or(256_usize, |v| v.max(0) as usize);
        let train_type = stmt
            .params
            .get("type")
            .and_then(WithValue::as_str)
            .unwrap_or("pq")
            .to_lowercase();
        let oversampling = stmt
            .params
            .get("oversampling")
            .and_then(WithValue::as_integer)
            .map_or(4_u32, |v| v.max(0) as u32);
        let sample_limit = stmt
            .params
            .get("sample")
            .and_then(WithValue::as_integer)
            .map(|v| v.max(0) as usize);
        let force = stmt
            .params
            .get("force")
            .and_then(WithValue::as_bool)
            .unwrap_or(false);

        Ok(Self {
            m,
            k,
            train_type,
            oversampling,
            sample_limit,
            force,
        })
    }

    /// Refuses the first `WITH` key (in sorted order, so the message is
    /// deterministic over the `HashMap`) that TRAIN does not read.
    fn reject_unknown_keys(stmt: &crate::velesql::TrainStatement) -> Result<()> {
        let mut unknown: Vec<&str> = stmt
            .params
            .keys()
            .map(String::as_str)
            .filter(|key| !TRAIN_PARAM_KEYS.contains(key))
            .collect();
        unknown.sort_unstable();
        match unknown.first() {
            None => Ok(()),
            Some(key) => Err(Error::InvalidQuantizerConfig(format!(
                "unknown TRAIN QUANTIZER parameter: '{key}'. Supported: {}",
                TRAIN_PARAM_KEYS.join(", ")
            ))),
        }
    }

    /// Validates basic constraints (m > 0, k > 0).
    ///
    /// Only PQ/OPQ consume `m` and `k`; `rabitq` and `sq8` derive everything
    /// from the vectors themselves, so demanding a dummy `m` for them was an
    /// incoherence, not a safeguard. Unknown types fall through — the
    /// dispatch rejects them with the full supported list.
    fn validate_basic(&self) -> Result<()> {
        if !matches!(self.train_type.as_str(), "pq" | "opq") {
            return Ok(());
        }
        if self.m == 0 {
            return Err(Error::InvalidQuantizerConfig(
                "m (num_subspaces) must be > 0".into(),
            ));
        }
        if self.k == 0 {
            return Err(Error::InvalidQuantizerConfig(
                "k (num_centroids) must be > 0".into(),
            ));
        }
        Ok(())
    }

    /// Validates dimension compatibility (dim % m == 0 for PQ/OPQ).
    fn validate_dimension(&self, dim: usize) -> Result<()> {
        if !matches!(self.train_type.as_str(), "rabitq" | "sq8") && !dim.is_multiple_of(self.m) {
            return Err(Error::InvalidQuantizerConfig(format!(
                "dimension {dim} is not divisible by m={}",
                self.m
            )));
        }
        Ok(())
    }
}
