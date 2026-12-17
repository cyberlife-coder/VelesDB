//! Brute-force and GPU-accelerated search methods for HNSW index.
//!
//! Extracted from `search.rs` for single-responsibility:
//! - `search_brute_force`: SIMD-optimized exact search for small indices, or a
//!   graph search when exact-distance features are off
//! - `search_brute_force_gpu`: GPU-accelerated search via wgpu
//! - `search_brute_force_buffered`: Buffer-reuse variant

use super::HnswIndex;
use crate::index::hnsw::params::SearchQuality;
use crate::scored_result::ScoredResult;

#[cfg(feature = "persistence")]
thread_local! {
    /// A vector in the form the graph stores it, for
    /// [`HnswIndex::score_as_stored`].
    static STORED_FORM: std::cell::RefCell<Vec<f32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl HnswIndex {
    /// Brute-force scan restricted to vectors in the bitmap.
    ///
    /// Iterates over bitmap IDs, resolves each to an internal index via
    /// `mappings`, retrieves the vector from `ContiguousVectors`, computes
    /// the exact SIMD distance, and returns the top-k results sorted by
    /// the index metric.
    ///
    /// IDs exceeding `u32::MAX` are not representable in `RoaringBitmap`
    /// and are unconditionally included (consistent with the HNSW+bitmap
    /// path in `search_hnsw_only_filtered`).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if query dimension is wrong.
    pub fn full_scan_with_bitmap(
        &self,
        query: &[f32],
        k: usize,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;

        if allowed_ids.is_empty() {
            return Ok(Vec::new());
        }

        let inner = self.inner.read();
        let results = inner.with_contiguous_vectors(|vectors| {
            // `allowed_ids` can hold up to u32::MAX entries, far more than
            // `vectors` ever stores — unmapped ids are skipped, so the
            // vector count bounds both the result and the reservation.
            let capacity = usize::try_from(allowed_ids.len())
                .unwrap_or(usize::MAX)
                .min(vectors.len());
            let mut scored: Vec<ScoredResult> = Vec::with_capacity(capacity);

            // Scan bitmap IDs (u32 range).
            self.score_bitmap_ids(query, allowed_ids, vectors, &mut scored);

            // Include IDs exceeding u32::MAX that cannot be represented in
            // RoaringBitmap — consistent with HNSW+bitmap path (search.rs).
            self.score_overflow_ids(query, vectors, &mut scored);

            self.metric.top_k_scored_results(&mut scored, k);
            scored
        });
        drop(inner);

        Ok(results)
    }

    /// Whether the graph keeps each vector unit-norm — its distance engine's
    /// rule ([`CachedSimdDistance::prenormalizes`]), which every graph of an
    /// `HnswIndex` is built with. Asking takes no lock: the metric is fixed
    /// at construction.
    ///
    /// [`CachedSimdDistance::prenormalizes`]: crate::index::hnsw::native::CachedSimdDistance::prenormalizes
    pub(crate) const fn stores_unit_norm(&self) -> bool {
        crate::index::hnsw::native::CachedSimdDistance::prenormalizes(self.metric)
    }

    /// The score the index gives `vector` once it stores it, for a vector
    /// read from the collection's storage. The graph keeps a Cosine vector
    /// normalized, so the vector is put in that form first — the kernel of
    /// the insert, on the same bits — and scored as every exhaustive scan
    /// scores ([`Self::compute_distance`]). A row not indexed yet, and a row a scan
    /// scores outside the index, then carry bit for bit the score the
    /// index's own search gives them.
    ///
    /// Takes no lock of the index: the stored form is the graph's
    /// ([`Self::stores_unit_norm`]), fixed at construction, and it is built
    /// in a thread-local buffer, so a scan calls it under the storage guards
    /// it already holds.
    #[cfg(feature = "persistence")]
    pub(crate) fn score_as_stored(&self, query: &[f32], vector: &[f32]) -> f32 {
        if !self.stores_unit_norm() {
            return self.compute_distance(query, vector);
        }
        STORED_FORM.with(|scratch| {
            let mut stored = scratch.borrow_mut();
            stored.clear();
            stored.extend_from_slice(vector);
            crate::simd_native::normalize_inplace_native(&mut stored);
            self.compute_distance(query, &stored)
        })
    }

    /// [`Self::score_as_stored`] for a row a `NEAR` reads from storage:
    /// `None` when the vector is not of the query's dimension, and the
    /// metric's worst score for a NaN, which then never outranks a row.
    #[cfg(feature = "persistence")]
    pub(crate) fn near_score_as_stored(&self, query: &[f32], vector: &[f32]) -> Option<f32> {
        if vector.len() != query.len() {
            return None;
        }
        let score = self.score_as_stored(query, vector);
        if !score.is_nan() {
            return Some(score);
        }
        Some(if self.metric.higher_is_better() {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        })
    }

    /// Scores vectors whose IDs are present in the bitmap (u32 range).
    fn score_bitmap_ids(
        &self,
        query: &[f32],
        allowed_ids: &roaring::RoaringBitmap,
        vectors: &crate::perf_optimizations::ContiguousVectors,
        scored: &mut Vec<ScoredResult>,
    ) {
        self.score_mapped_ids(query, allowed_ids.iter().map(u64::from), vectors, scored);
    }

    /// Scores the vector each mapped id's slot holds; an unmapped id is
    /// skipped.
    fn score_mapped_ids(
        &self,
        query: &[f32],
        ids: impl Iterator<Item = u64>,
        vectors: &crate::perf_optimizations::ContiguousVectors,
        scored: &mut Vec<ScoredResult>,
    ) {
        for id in ids {
            if let Some(idx) = self.mappings.get_idx(id) {
                if let Some(vec) = vectors.get(idx) {
                    scored.push(ScoredResult::new(id, self.compute_distance(query, vec)));
                }
            }
        }
    }

    /// Scores vectors whose IDs exceed `u32::MAX` (not representable in `RoaringBitmap`).
    ///
    /// These are unconditionally included, consistent with the HNSW+bitmap
    /// path in `search_hnsw_only_filtered`.
    fn score_overflow_ids(
        &self,
        query: &[f32],
        vectors: &crate::perf_optimizations::ContiguousVectors,
        scored: &mut Vec<ScoredResult>,
    ) {
        // Fast path: no overflow id was ever registered (virtually every
        // deployment), so the O(N) full-mapping sweep below has nothing to
        // find — skip it entirely instead of paying one DashMap lookup per
        // stored vector on every filtered query.
        if vectors.is_empty() || !self.mappings.has_overflow_ids() {
            return;
        }
        for idx in 0..vectors.len() {
            let Some(id) = self.mappings.get_id(idx) else {
                continue;
            };
            if u32::try_from(id).is_ok() {
                continue;
            }
            if let Some(vec) = vectors.get(idx) {
                scored.push(ScoredResult::new(id, self.compute_distance(query, vec)));
            }
        }
    }

    /// The exhaustive scan of `Perfect` and of an index small enough to
    /// scan: every stored vector scored, on every index — the graph keeps
    /// its vectors whatever the exact-distance features. An index whose
    /// graph holds no vector is walked.
    pub(super) fn scan_every_row(&self, query: &[f32], k: usize) -> Vec<ScoredResult> {
        if self.graph_vector_count() == 0 {
            let ef_search = SearchQuality::Accurate.ef_search_for_scale(k, self.len());
            return self.search_hnsw_only(query, k, ef_search);
        }
        self.scan_stored_rows(query, k)
    }

    /// The `k` rows the exhaustive scan keeps ([`Self::scan_every_row`]),
    /// each carrying the graph's score, best first by it: the scan of a
    /// search that reads every row and returns the graph's score, as the
    /// scan of a bitmap does for the same search (`scan_bitmap`).
    #[cfg(feature = "persistence")]
    pub(super) fn graph_scored_scan(&self, query: &[f32], k: usize) -> Vec<ScoredResult> {
        let rows = self.scan_every_row(query, k);
        let mut rows = self.graph_scored(query, &rows);
        self.metric.sort_scored_results(&mut rows);
        rows
    }

    /// Performs brute-force search: the exact top-k under the index's own
    /// distance, ties aside.
    ///
    /// Uses rayon-parallelized distance computation across all stored vectors.
    /// Falls back to HNSW graph search when the index's exact-distance
    /// features are off (`enable_vector_storage = false`).
    ///
    /// # Performance
    ///
    /// O(n / cores) where n = number of vectors. Best for small indices
    /// (<10k vectors) or when the exact top-k is required.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub fn search_brute_force(
        &self,
        query: &[f32],
        k: usize,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;

        // With exact-distance features off, fall back to HNSW graph search.
        // RF-DEDUP: reuse search_hnsw_only instead of duplicating neighbour mapping.
        // Issue #699 follow-up: ef_search_for_scale aligns this fallback with
        // HnswIndex::search_with_quality on >10K datasets. The Accurate intent
        // here (since we can't run brute force) deserves the scaled ef pool.
        if !self.enable_vector_storage || self.graph_vector_count() == 0 {
            let ef_search = SearchQuality::Accurate.ef_search_for_scale(k, self.len());
            return Ok(self.search_hnsw_only(query, k, ef_search));
        }

        // RF-DEDUP: delegate to rayon-parallelized implementation
        Ok(self.brute_force_search_rayon(query, k))
    }

    /// Performs GPU-accelerated brute-force search if available.
    ///
    /// Uses `ContiguousVectors::gather_flat()` to produce a single contiguous
    /// buffer for GPU upload, avoiding per-vector heap allocations from the
    /// older `collect_for_parallel()` path.
    ///
    /// Returns `None` without the `gpu` feature, when the index's
    /// exact-distance features are off, when no GPU is available, when the
    /// index has no live vector, when a concurrent delete desyncs the
    /// snapshot, when the metric has no GPU shader (Hamming, Jaccard), or when
    /// the GPU dispatch fails or returns a score count that does not match the
    /// snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub fn search_brute_force_gpu(
        &self,
        query: &[f32],
        k: usize,
    ) -> crate::error::Result<Option<Vec<ScoredResult>>> {
        self.validate_dimension(query)?;

        #[cfg(feature = "gpu")]
        {
            Ok(self.search_brute_force_gpu_inner(query, k))
        }

        #[cfg(not(feature = "gpu"))]
        {
            let _ = (query, k); // Suppress unused warnings
            Ok(None)
        }
    }

    /// GPU brute-force inner implementation using `ContiguousVectors`.
    ///
    /// Snapshots all valid vectors under a brief read lock, then releases
    /// the lock before the GPU round-trip (buffer upload + compute + poll +
    /// readback = 5-50 ms). This prevents writer starvation during GPU dispatch.
    ///
    /// Separated from `search_brute_force_gpu` to keep the `#[cfg]` blocks
    /// minimal and the logic testable.
    ///
    /// Returns `None` in the cases [`Self::search_brute_force_gpu`] lists.
    /// This function's `enable_vector_storage` check is the one guard every GPU
    /// brute-force path goes through.
    ///
    /// RF-DEDUP: `pub(crate)` so `batch.rs` reuses it for
    /// `brute_force_search_parallel` and the test-only
    /// `brute_force_search_gpu_dispatch` instead of duplicating the logic.
    #[cfg(feature = "gpu")]
    pub(crate) fn search_brute_force_gpu_inner(
        &self,
        query: &[f32],
        k: usize,
    ) -> Option<Vec<ScoredResult>> {
        use crate::gpu::GpuAccelerator;

        // Exact-distance features off: no GPU brute force either. Both GPU
        // paths (`search_brute_force_gpu`, `brute_force_search_parallel` above
        // its threshold) come through here.
        if !self.enable_vector_storage {
            return None;
        }
        let gpu = GpuAccelerator::global()?;

        // Snapshot vectors under a brief read lock, then release before GPU dispatch
        let (id_map, flat_vectors) = {
            let inner = self.inner.read();
            inner.with_contiguous_vectors(|vectors| {
                let (indices, id_map) = self.build_brute_force_id_map(vectors.len());
                if id_map.is_empty() {
                    return None;
                }
                let flat = vectors.gather_flat(&indices);
                // Concurrent deletion can make gather_flat skip invalidated indices,
                // producing fewer elements than expected. Detect the desync and fall
                // back to CPU search (caller treats None as "GPU unavailable").
                let expected_len = indices.len() * vectors.dimension();
                if flat.len() != expected_len {
                    return None;
                }
                Some((id_map, flat))
            })
        }?;

        // Lock released -- GPU dispatch is lock-free
        let scores = gpu
            .batch_distance_for_metric(self.metric, &flat_vectors, query, self.dimension)?
            .ok()?;

        // Guard: GPU must return exactly one score per vector. If mismatched
        // (e.g., shader error or buffer desync), fall back to CPU search.
        if scores.len() != id_map.len() {
            return None;
        }

        let mut results: Vec<ScoredResult> = id_map
            .into_iter()
            .zip(scores)
            .map(|(id, score)| ScoredResult::new(id, self.clamp_score_for_metric(score)))
            .collect();

        self.metric.sort_scored_results(&mut results);
        results.truncate(k);
        Some(results)
    }

    /// Builds parallel `indices` and `id_map` vectors for GPU brute-force.
    ///
    /// Iterates all internal indices `0..count`, keeping only those that have
    /// a valid external ID mapping (i.e., not deleted).
    #[cfg(feature = "gpu")]
    fn build_brute_force_id_map(&self, count: usize) -> (Vec<usize>, Vec<u64>) {
        let mut indices = Vec::with_capacity(count);
        let mut id_map = Vec::with_capacity(count);
        for idx in 0..count {
            if let Some(id) = self.mappings.get_id(idx) {
                indices.push(idx);
                id_map.push(id);
            }
        }
        (indices, id_map)
    }

    /// Performs brute-force SIMD search with buffer reuse optimization.
    ///
    /// This is functionally identical to `search_brute_force` but may reuse
    /// internal buffers for better performance in repeated calls.
    ///
    /// # Performance
    ///
    /// O(n) where n = number of vectors. Best for small indices (<10k vectors)
    /// or when the exact top-k is required.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub fn search_brute_force_buffered(
        &self,
        query: &[f32],
        k: usize,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        // Currently identical to search_brute_force - buffer reuse is internal optimization
        self.search_brute_force(query, k)
    }
}
