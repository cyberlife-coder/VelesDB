//! Runtime SIMD level detection and dispatch wiring.

#[cfg(feature = "persistence")]
pub(crate) mod codes;
mod cosine;
mod dot;
mod euclidean;
mod hamming;

pub use cosine::{batch_cosine_native, cosine_normalized_native, cosine_similarity_native};
pub use dot::{batch_dot_product_native, dot_product_native};
pub use euclidean::{
    batch_euclidean_native, batch_squared_l2_native, euclidean_native, norm_native,
    normalize_inplace_native, squared_l2_native,
};
pub use hamming::{
    batch_hamming_native, batch_jaccard_native, hamming_binary_native, hamming_distance_native,
    jaccard_similarity_native,
};

/// SIMD capability level detected at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SimdLevel {
    /// AVX-512F on top of the AVX2 + FMA baseline (x86_64 only).
    Avx512,
    /// AVX2 + FMA available (x86_64 only).
    Avx2,
    /// NEON available (aarch64, always true).
    Neon,
    /// Scalar fallback.
    Scalar,
}

impl std::fmt::Display for SimdLevel {
    /// The level as a diagnostic names it: `velesdb simd info` prints this.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Avx512 => "AVX-512F (x86_64, on the AVX2 + FMA baseline)",
            Self::Avx2 => "AVX2 + FMA (x86_64)",
            Self::Neon => "NEON (aarch64)",
            Self::Scalar => "scalar (no SIMD level this build can use)",
        })
    }
}

static SIMD_LEVEL: std::sync::OnceLock<SimdLevel> = std::sync::OnceLock::new();

#[inline]
pub(super) fn dot_product_scalar(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

#[inline]
pub(super) fn squared_l2_scalar(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| {
            let d = x - y;
            d * d
        })
        .sum()
}

/// AVX2 + FMA — the baseline every non-scalar x86 level is built on.
///
/// `Avx512` is not a superset of `Avx2` in this dispatcher: an AVX-512 arm
/// that has no kernel for the input width falls through to the AVX2 kernel
/// (`hamming`, `jaccard`, `scale_inplace`), and those carry
/// `#[target_feature(enable = "avx2")]`. Granting `Avx512` on `avx512f` alone
/// would satisfy their safety contract with an ISA folk theorem rather than a
/// check — every shipping AVX-512 part does advertise AVX2, but a hypervisor
/// that masks CPUID need not, and the result there is an illegal instruction.
/// Requiring the baseline makes the fall-through sound by construction.
#[cfg(target_arch = "x86_64")]
fn has_avx2_baseline() -> bool {
    is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")
}

fn detect_simd_level() -> SimdLevel {
    let level;

    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx512f") && has_avx2_baseline() {
            level = SimdLevel::Avx512;
        } else if has_avx2_baseline() {
            level = SimdLevel::Avx2;
        } else {
            level = SimdLevel::Scalar;
        }
    }

    #[cfg(target_arch = "aarch64")]
    {
        level = SimdLevel::Neon;
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        level = SimdLevel::Scalar;
    }

    level
}

#[inline]
#[must_use]
/// Returns the cached SIMD level for the current process.
pub fn simd_level() -> SimdLevel {
    *SIMD_LEVEL.get_or_init(detect_simd_level)
}

#[inline]
#[must_use]
pub fn has_avx512vl() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        return is_x86_feature_detected!("avx512vl");
    }
    #[allow(unreachable_code)]
    false
}

#[inline]
#[must_use]
pub fn has_avx512bw() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        return is_x86_feature_detected!("avx512bw");
    }
    #[allow(unreachable_code)]
    false
}

#[inline]
#[must_use]
pub fn has_avx512vnni() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        return is_x86_feature_detected!("avx512vnni");
    }
    #[allow(unreachable_code)]
    false
}

/// Returns `true` if the CPU supports AVX-512 VPOPCNTDQ (native 64-bit popcount).
///
/// Available on Ice Lake (client), Cascade Lake (server), and Zen4+ CPUs.
/// Enables `_mm512_popcnt_epi64` for hardware-accelerated binary Hamming distance.
#[inline]
#[must_use]
pub fn has_avx512vpopcntdq() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        return is_x86_feature_detected!("avx512vpopcntdq");
    }
    #[allow(unreachable_code)]
    false
}

/// Batch distance computation with multi-level prefetch hints.
///
/// Applies a single-pair distance function to each candidate against the query,
/// using software prefetching to hide memory latency for upcoming candidates.
/// This eliminates the identical batch loop pattern duplicated across all metrics.
#[inline]
#[must_use]
pub(super) fn batch_with_prefetch(
    candidates: &[&[f32]],
    query: &[f32],
    distance_fn: fn(&[f32], &[f32]) -> f32,
) -> Vec<f32> {
    let mut results = Vec::with_capacity(candidates.len());
    for (i, candidate) in candidates.iter().enumerate() {
        dot::batch_prefetch_candidate(candidates, i);
        results.push(distance_fn(candidate, query));
    }
    results
}

#[inline]
/// Warms up runtime SIMD dispatch cache and CPU caches for common dimensions.
///
/// Logs the detected SIMD level on non-WASM targets for diagnostics.
pub fn warmup_simd_cache() {
    // Log detected SIMD level for diagnostics (skipped in WASM)
    #[cfg(feature = "persistence")]
    tracing::info!("SIMD dispatch: {:?} detected", simd_level());

    let warmup_size = 768;
    let a: Vec<f32> = vec![0.01; warmup_size];
    let b: Vec<f32> = vec![0.01; warmup_size];
    for _ in 0..3 {
        let _ = dot_product_native(&a, &b);
        let _ = cosine_similarity_native(&a, &b);
    }
}

/// Pre-resolved SIMD kernels for repeated distance operations at a fixed dimension.
#[derive(Clone, Copy)]
pub struct DistanceEngine {
    dot_product_fn: fn(&[f32], &[f32]) -> f32,
    squared_l2_fn: fn(&[f32], &[f32]) -> f32,
    cosine_fn: fn(&[f32], &[f32]) -> f32,
    hamming_fn: fn(&[f32], &[f32]) -> f32,
    jaccard_fn: fn(&[f32], &[f32]) -> f32,
    dimension: usize,
}

impl std::fmt::Debug for DistanceEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let avx512_ext = (
            has_avx512vl(),
            has_avx512bw(),
            has_avx512vnni(),
            has_avx512vpopcntdq(),
        );
        f.debug_struct("DistanceEngine")
            .field("dimension", &self.dimension)
            .field("simd_level", &simd_level())
            .field("avx512_ext(vl,bw,vnni,vpopcntdq)", &avx512_ext)
            .finish_non_exhaustive()
    }
}

// `DistanceEngine` holds only `fn(...)` pointers and a `usize`, all of which are
// `Send + Sync` by construction, so the auto-derived impls are correct — an
// explicit `unsafe impl` would only be noise (and, being unconditional, would
// silently mask a future non-`Send` field). This compile-time assertion is the
// real guard: adding a `!Send`/`!Sync` field breaks the build here rather than
// permitting a data race.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DistanceEngine>();
};

impl DistanceEngine {
    /// Creates a distance engine and resolves SIMD kernels once for `dimension`.
    #[must_use]
    pub fn new(dimension: usize) -> Self {
        let level = simd_level();
        Self {
            dot_product_fn: dot::resolve_dot_product(level, dimension),
            squared_l2_fn: euclidean::resolve_squared_l2(level, dimension),
            cosine_fn: cosine::resolve_cosine(level, dimension),
            hamming_fn: hamming::resolve_hamming(level, dimension),
            jaccard_fn: hamming::resolve_jaccard(level, dimension),
            dimension,
        }
    }

    /// Dispatches to a pre-resolved kernel with release-mode dimension checks.
    ///
    /// The kernels were resolved for `self.dimension` at construction time;
    /// calling them with a different length would read out of bounds, so the
    /// asserts must hold in release builds (same policy as `dot_product_native`).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn dispatch(&self, kernel: fn(&[f32], &[f32]) -> f32, a: &[f32], b: &[f32]) -> f32 {
        assert_eq!(a.len(), b.len(), "Vector dimensions must match");
        assert_eq!(
            a.len(),
            self.dimension,
            "Vector dimension mismatch with engine"
        );
        kernel(a, b)
    }

    /// Computes dot product with the pre-resolved kernel.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn dot_product(&self, a: &[f32], b: &[f32]) -> f32 {
        self.dispatch(self.dot_product_fn, a, b)
    }

    /// Computes squared L2 with the pre-resolved kernel.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn squared_l2(&self, a: &[f32], b: &[f32]) -> f32 {
        self.dispatch(self.squared_l2_fn, a, b)
    }

    /// Computes Euclidean distance (includes sqrt).
    ///
    /// Returns `sqrt(sum((a_i - b_i)^2))`. Used by brute-force search and
    /// public API paths where the actual Euclidean distance is needed.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn euclidean(&self, a: &[f32], b: &[f32]) -> f32 {
        self.squared_l2(a, b).sqrt()
    }

    /// Computes squared Euclidean distance (no sqrt).
    ///
    /// Equivalent to [`squared_l2_native()`] -- exists for semantic clarity
    /// at call sites that emphasize the "Euclidean without sqrt" intent.
    ///
    /// Returns `sum((a_i - b_i)^2)`. Used by HNSW graph traversal where
    /// only ordering matters and sqrt can be deferred to the final results,
    /// saving one `f32::sqrt()` per distance computation in the hot loop.
    ///
    /// [`squared_l2_native()`]: super::dispatch::squared_l2_native
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn euclidean_squared(&self, a: &[f32], b: &[f32]) -> f32 {
        self.dispatch(self.squared_l2_fn, a, b)
    }

    /// Computes cosine similarity with the pre-resolved kernel.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn cosine_similarity(&self, a: &[f32], b: &[f32]) -> f32 {
        self.dispatch(self.cosine_fn, a, b)
    }

    /// Computes Hamming distance with the pre-resolved kernel.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn hamming(&self, a: &[f32], b: &[f32]) -> f32 {
        self.dispatch(self.hamming_fn, a, b)
    }

    /// Computes Jaccard similarity with the pre-resolved kernel.
    ///
    /// Clamped to the declared `[0, 1]` range: the engine resolves a raw
    /// kernel pointer, bypassing [`crate::DistanceMetric::calculate`] where the bound
    /// is enforced — an engine caller must not see a different score than
    /// `calculate` on the same pair (#2095).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    #[must_use]
    pub fn jaccard(&self, a: &[f32], b: &[f32]) -> f32 {
        self.dispatch(self.jaccard_fn, a, b).clamp(0.0, 1.0)
    }

    /// Returns the dimension this engine is specialized for.
    #[inline]
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.dimension
    }
}
