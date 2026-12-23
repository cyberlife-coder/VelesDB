# VelesDB Soundness Documentation

> **Purpose**: Enable Rust senior reviewers to audit unsafe code without reading the entire codebase.
> **Last Updated**: 2026-06-12 (full production unsafe audit — 34 source files;
> inventory: `grep -rlE 'unsafe (\{|fn|impl)' crates/velesdb-core/src --include='*.rs'`,
> test-only files excluded)
>
> **Inventory today**: **36 production files** hold `unsafe`, in the crates
> `velesdb-core`, `velesdb-node` and `velesdb-wasm`.
> [`scripts/tests/test_soundness_coverage.py`](../scripts/tests/test_soundness_coverage.py)
> derives that list from the tree and fails when one of those files is not
> named on this page, when the inventory below names a file that holds none,
> or when this count or this list of crates drifts.

## Table of Contents

1. [Overview](#overview)
2. [SIMD Intrinsics](#simd-intrinsics)
3. [Memory Allocation](#memory-allocation)
4. [Memory-Mapped I/O](#memory-mapped-io)
5. [Pointer Operations](#pointer-operations)
6. [HNSW Graph Unsafe Operations](#hnsw-graph-unsafe-operations)
7. [Concurrency](#concurrency)
8. [FFI Boundaries](#ffi-boundaries)
9. [Soundness Checklist](#soundness-checklist)

---

## Overview

VelesDB uses `unsafe` code in the following categories:

| Category | Purpose | Files |
|----------|---------|-------|
| **SIMD (consolidated)** | AVX-512/AVX2/NEON distance kernels | `simd_native/x86_avx512.rs`, `simd_native/x86_avx512/hamming_jaccard.rs`, `simd_native/x86_avx2/`, `simd_native/x86_avx2_similarity.rs`, `simd_native/neon.rs`, `simd_native/neon_hamming_jaccard.rs` |
| **SIMD (dispatch)** | Runtime feature detection + dispatch to ISA kernels | `simd_native/dispatch/dot.rs`, `simd_native/dispatch/euclidean.rs`, `simd_native/dispatch/cosine.rs`, `simd_native/dispatch/hamming.rs` |
| **SIMD (reduction)** | Horizontal sum helpers for accumulator registers | `simd_native/reduction.rs` |
| **SIMD (ADC)** | Asymmetric Distance Computation for PQ search | `simd_native/adc.rs` |
| **SIMD (RaBitQ)** | AVX-512 VPOPCNTDQ for binary Hamming distance | `simd_native/x86_avx512/hamming_jaccard.rs` (kernels consolidated; the RaBitQ quantizer files hold none) |
| **SIMD (trigram)** | AVX2/AVX-512 trigram extraction | `index/trigram/simd.rs` |
| **SIMD (bench helpers)** | Direct kernel calls behind runtime feature detection | `internal_bench.rs` |
| **Prefetch (x86)** | Software prefetch hints (`_mm_prefetch`) | `simd_native/prefetch.rs`, `perf_optimizations.rs` |
| **Prefetch (ARM64)** | Inline ASM `prfm` instructions | `simd_neon_prefetch.rs` |
| **Alloc** | Custom aligned allocations + RAII | `perf_optimizations.rs`, `alloc_guard.rs`, `contiguous_ops.rs`, `contiguous_resize.rs` |
| **Mmap** | Memory-mapped file I/O | `storage/mmap.rs`, `storage/mmap_capacity.rs`, `storage/mmap/wal_replay.rs`, `storage/guard.rs`, `contiguous_file_arena.rs` |
| **Pointers** | Raw pointer operations for performance | `storage/vector_bytes.rs`, `storage/compaction.rs` |
| **OS handles (Windows)** | Reopening a file by handle to truncate an append-only log | `storage/append_log.rs` |
| **HNSW unchecked** | `get_unchecked` on hot-path vector access | `index/hnsw/native/graph/neighbors.rs`, `index/hnsw/native/graph/search.rs`, `index/hnsw/native/graph/search_state.rs` |
| **HNSW drop order** | `ManuallyDrop::drop` for field ordering | `index/hnsw/index/mod.rs`, `index/hnsw/index/vacuum.rs` |
| **Send/Sync** | Manual `Send`/`Sync` impls | `perf_optimizations.rs`, `alloc_guard.rs`, `storage/guard.rs`, `contiguous_file_arena.rs` |
| **FFI** | WASM byte reinterpretation; a napi trait method that is `unsafe` by signature | `velesdb-wasm/src/serialization.rs`, `velesdb-node/src/tasks.rs` |

> The former `MaybeUninit` graph-edge memory pool
> (`collection/graph/memory_pool/`) has been **removed from the codebase**; its
> section was dropped from this audit accordingly.

---

## SIMD Intrinsics

### Modules: `crates/velesdb-core/src/simd_native/x86_avx512.rs` and `simd_native/x86_avx512/hamming_jaccard.rs`

**Functions** (all `unsafe fn` with `#[target_feature(enable = "avx512f")]`):
- `dot_product_avx512()` / `dot_product_avx512_4acc()` / `dot_product_avx512_8acc()`
- `squared_l2_avx512()` / `squared_l2_avx512_4acc()` / `squared_l2_avx512_8acc()`
- `cosine_fused_avx512()` / `cosine_fused_avx512_4acc()` / `cosine_fused_avx512_8acc()`
- `hamming_avx512()` / `hamming_avx512_4acc()` - Hamming distance on f32 vectors
- `jaccard_avx512()` / `jaccard_avx512_4acc()` / `jaccard_avx512_8acc()`
- `hamming_binary_avx512()` / `hamming_binary_avx512_vpopcntdq()` - Binary Hamming

The Hamming/Jaccard/binary-Hamming kernels live in the `x86_avx512/`
child file (the same split `neon.rs` / `neon_hamming_jaccard.rs` models) and
are re-exported under the `x86_avx512::` paths callers already use.

**Invariants**:
1. `#[target_feature(enable = "avx512f")]` enforces CPU feature at function level
2. Runtime feature detection via `simd_level()` ALWAYS precedes the call
3. `a.len() == b.len()` is asserted in the public dispatch API
4. Unaligned loads (`_mm512_loadu_ps`) used throughout - no alignment requirement
5. Masked remainder handling via `_mm512_maskz_loadu_ps` for tail elements
6. Multi-accumulator variants (4-acc, 8-acc) use ILP to hide FMA latency

### Modules: `crates/velesdb-core/src/simd_native/x86_avx2/dot.rs` and `simd_native/x86_avx2/l2.rs`

**Functions** (all `unsafe fn` with `#[target_feature(enable = "avx2,fma")]`):
- `dot_product_avx2()` / `dot_product_avx2_1acc()` / `dot_product_avx2_4acc()`
- `squared_l2_avx2()` / `squared_l2_avx2_1acc()` / `squared_l2_avx2_4acc()`
- `dot_avx2_remainder()` / `dot_avx2_tail_under16()` - remainder handling

**Invariants**:
1. `#[target_feature(enable = "avx2,fma")]` enforces CPU features
2. Pointer arithmetic bounded by `a.len()` (loop end pointer = `a.as_ptr().add(len)`)
3. Unaligned loads via `_mm256_loadu_ps`
4. Remainder loops handle `len % (4*8)` or `len % 8` elements safely

### Module: `crates/velesdb-core/src/simd_native/x86_avx2_similarity.rs`

**Functions** (all `unsafe fn` with `#[target_feature(enable = "avx2,fma")]`):
- `cosine_fused_avx2()` / `cosine_fused_avx2_2acc()` - Fused cosine similarity
- `hamming_avx2()` - Hamming distance (f32 vectors)
- `hamming_binary_avx2()` - Binary Hamming distance (u64 vectors)
- `jaccard_avx2()` - Jaccard similarity
- Helper functions: `cosine_avx2_remainder()`, `hamming_avx2_fp_acc()`, `jaccard_avx2_remainder()`

**Invariants**: Same as AVX2 dot/L2 above. `hamming_binary_avx2` operates on `&[u64]`
slices with popcount via `_mm256_set_epi8` LUT.

### Modules: `crates/velesdb-core/src/simd_native/neon.rs` and `simd_native/neon_hamming_jaccard.rs`

**Functions** (`#[cfg(target_arch = "aarch64")]`; NEON is mandatory on AArch64,
so there is no `#[target_feature]` and no runtime detection):
- `pub(crate) unsafe fn` kernels: `dot_product_neon()` / `squared_l2_neon()` /
  `cosine_neon()` / `hamming_neon()` / `jaccard_neon()` / `hamming_binary_neon()`,
  and the private `dot_product_neon_4acc()` / `squared_l2_neon_4acc()` they call.
  They were safe `fn`s until #1965, although nothing in them checks lengths: a
  shorter `b` was read past its end with no `unsafe` at the call site.
- `unsafe fn` helpers: `squared_l2_neon_1acc()`, `hamming_neon_{1,4}acc()`,
  `jaccard_neon_{1,4}acc()`, the `cosine_fused_neon_*` loops, `reduce_4acc_neon()`
  and `neon_fma_compat()`
- The public entry points are the runtime-dispatched `simd_native::*_native`
  functions and `DistanceEngine`; nothing outside `simd_native` calls these kernels

**Invariants**:
1. `#[cfg(target_arch = "aarch64")]` guarantees NEON availability (mandatory on AArch64)
2. `a.len() == b.len()` is each kernel's `# Safety` precondition, checked by its
   caller: every public entry point (`*_native`, `DistanceEngine::dispatch`) runs
   `assert_eq!(a.len(), b.len())`, in release too, and each `unsafe` call site
   names that assert in its `SAFETY` comment
3. The single-accumulator loops take `len / 4` chunks and handle the `len % 4`
   left by scalar indexing
4. The 16-wide kernels (`dot_product_neon_4acc`, `squared_l2_neon_4acc`,
   `cosine_fused_neon_4acc`) run `len / 16 * 16` elements in the main body and
   the 0–15 left through raw pointers. Both bounds come from `bounds_16wide`,
   derived from `a`'s own `as_ptr_range()`, never from a subslice such as
   `a[..main]`: that pointer may not be read past its own end (Stacked
   Borrows), and the tail reads exactly there. `neon_bounds_tests` pins it
   under Miri when run by hand (the command is in the test's doc); no CI job
   runs it yet, which #2397 tracks
5. `hamming_neon_4acc` and `jaccard_neon_4acc` also run `len / 16 * 16`
   elements in the main body, but handle the rest by slice indexing, which is
   bounds-checked
6. `hamming_binary_neon` loads two `u64` at a time while `i + 2 <= len`, then
   handles an odd last word by indexing

**Why It's Sound**:
```rust
// SAFETY: NEON load and FMA require in-bounds pointers.
// - Condition 1: Loop invariant `offset + 4 <= chunks * 4 <= len`.
// - Condition 2: `a` and `b` have equal length (the kernel's `# Safety` precondition).
let va = vld1q_f32(a.as_ptr().add(offset));
let vb = vld1q_f32(b.as_ptr().add(offset));
sum = vfmaq_f32(sum, va, vb);
```

### Module: `crates/velesdb-core/src/simd_native/dispatch/` (4 files hold unsafe code)

**Files**:
- `simd_native/dispatch/mod.rs` — no `unsafe`: holds `DistanceEngine`, see below
- `simd_native/dispatch/dot.rs` — Dot product dispatch to AVX-512/AVX2/scalar
- `simd_native/dispatch/euclidean.rs` — Euclidean/L2 dispatch + `scale_inplace_avx2`
- `simd_native/dispatch/cosine.rs` — Cosine similarity dispatch
- `simd_native/dispatch/hamming.rs` — Hamming/Jaccard/binary Hamming dispatch

**Pattern**: Each dispatch function checks `simd_level()` (cached runtime detection)
and calls the appropriate `unsafe` target-featured kernel.

```rust
pub fn dot_product_native(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    match simd_level() {
        SimdLevel::Avx512 if a.len() >= 1024 =>
            // SAFETY: simd_level() confirmed AVX-512F support.
            unsafe { dot_product_avx512_8acc(a, b) },
        // ...
    }
}
```

**`dispatch/mod.rs`**: `DistanceEngine` holds only `fn(...)` pointers and a
`usize`, so it is `Send + Sync` by auto-derivation and carries no
`unsafe impl`. A compile-time assertion in the module keeps it so: a field
that is not `Send + Sync` breaks the build there.

```rust
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DistanceEngine>();
};
```

**`dispatch/euclidean.rs`**: Contains `unsafe fn scale_inplace_avx2()` for
in-place vector normalization using `_mm256_mul_ps`.

**Why Dispatch Is Sound**:
- `simd_level()` caches `OnceLock<SimdLevel>` from `is_x86_feature_detected!`
- Every `unsafe` call site is preceded by an `simd_level()` match arm
- Dimension assertions are in the public API before any unsafe call
- `DistanceEngine::dispatch` enforces `assert_eq!` (release mode included) on
  both input lengths and the engine dimension: kernels are pre-resolved for a
  fixed dimension, so a mismatched call would otherwise read out of bounds

### Module: `crates/velesdb-core/src/simd_native/reduction.rs`

**Functions**:
- `hsum_avx256()` - Horizontal sum of AVX2 `__m256` register
- `hsum_avx512()` - Horizontal sum of AVX-512 `__m512` register

**Macros** (expand inside `unsafe` contexts at call sites):
- `simd_4acc_dot_loop!` / `simd_4acc_l2_loop!` - 4-accumulator unrolled loops
- `simd_8acc_dot_loop!` / `simd_8acc_l2_loop!` - 8-accumulator unrolled loops

**Invariants**:
1. All functions require CPU features enforced by `#[target_feature]`
2. No pointer arithmetic or memory access - operate purely on register values
3. Macros accept only validated pointers from loop-bounded callers

**Why It's Sound**:
```rust
// SAFETY: All intrinsics require AVX2 which is guaranteed by #[target_feature].
// No pointer arithmetic or memory access — operates purely on register values.
```

### Module: `crates/velesdb-core/src/simd_native/adc.rs`

**Functions**:
- `adc_distances_batch()` - Public dispatch for PQ ADC distance computation
- `adc_single_avx2()` - AVX2 gather-based ADC (8 subspaces per iteration)
- `adc_single_neon()` - NEON ADC (4 subspaces per iteration, `get_unchecked`)

**Invariants**:
1. Runtime feature detection via `simd_level()` before calling SIMD path
2. `code.len() == m` asserted via `debug_assert_eq!` in each kernel
3. `code[i] < k` for all `i` asserted via `debug_assert!` at function entry
4. AVX2 gather indices computed as `subspace * k + code[subspace]`, bounded by `m * k`
5. Scalar fallback exists for CPUs without AVX2 or NEON
6. (#895) The `code[i] < k` precondition (3) — only a `debug_assert!` here — is
   upheld for codes originating from a deserialized on-disk codebook by
   **load-time validation**: every PQ code is checked `< num_centroids` and the
   OPQ rotation length `== dim * dim` after deserialization (`quantization/pq.rs`,
   `quantization/pq_persistence.rs`). An invalid code is skipped gracefully
   rather than reaching the gather, so the release-mode OOB gather / scalar-path
   panic class is closed before the unsafe kernel runs.

**Why It's Sound**:
```rust
// AVX2: _mm256_i32gather_ps reads f32 at base_ptr + index * 4.
// Each index = subspace * k + code[subspace] < m * k = lut.len().
// Scale = 4 = size_of::<f32>(), matching lut element type.
let gathered = _mm256_i32gather_ps::<4>(lut.as_ptr(), indices);

// NEON: get_unchecked with bounds verified by debug_assert at entry.
let vals: [f32; 4] = [
    *lut.get_unchecked(base * k + usize::from(*code.get_unchecked(base))),
    // ...
];
```

### Module: `crates/velesdb-core/src/simd_native/prefetch.rs`

**Functions**:
- `prefetch_vector()` - Prefetch `&[f32]` into L1 cache (`_mm_prefetch` / NEON)
- `prefetch_vector_from_u16()` - Prefetch `&[u16]` (PQ code vectors)
- `prefetch_vector_u64()` - Prefetch `&[u64]` (RaBitQ binary codes)
- `prefetch_vector_multi_cache_line()` - Multi-level cache prefetch (L1/L2/L3)
- `prefetch_multi_x86()` / `prefetch_multi_arm64()` - Platform-specific helpers

**Invariants**:
1. `_mm_prefetch` is a non-faulting hint instruction on x86_64
2. Pointer offsets are bounded by `vector_bytes` checks before `unsafe { base.add(...) }`
3. ARM64 `prefetch_multi_arm64()` uses `unsafe { base.add() }` only when
   `vector_bytes > offset` is verified
4. Graceful degradation: no-op on unsupported architectures

### Module: `crates/velesdb-core/src/simd_neon_prefetch.rs`

**Functions** (all `#[cfg(target_arch = "aarch64")]`):
- `prefetch_read_l1()` / `prefetch_read_l2()` / `prefetch_read_l3()` - Read prefetch
- `prefetch_write_l1()` - Write prefetch
- `prefetch_vector_neon()` - Multi-line vector prefetch with 128B stride

**Unsafe**: Inline assembly `core::arch::asm!("prfm pldl1keep, [{ptr}]")`

**Invariants**:
1. ARM `prfm` instructions are non-faulting hints (ARM Architecture Reference Manual)
2. Invalid or out-of-bounds pointers are tolerated by hardware
3. `options(nostack, preserves_flags)` ensures no stack or flag side effects
4. Pointer offsets in `prefetch_vector_neon()` are guarded by `vector_bytes > offset`

**Why It's Sound**:
```rust
// SAFETY: `asm!(prfm ...)` emits a prefetch hint only.
// - Condition 1: `prfm` does not dereference memory architecturally.
// - Condition 2: Invalid pointers are tolerated by hardware for prefetch hints.
unsafe {
    core::arch::asm!(
        "prfm pldl1keep, [{ptr}]",
        ptr = in(reg) ptr,
        options(nostack, preserves_flags)
    );
}
```

**Forbidden Scenarios**:
- None: all prefetch instructions (x86 `_mm_prefetch`, ARM `prfm`) are
  architecturally non-faulting hints. Invalid addresses are silently ignored.

**Why It's Sound (shared across all SIMD kernels)**:
```rust
// Public API enforces precondition
pub fn dot_product_native(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len(), "Vector dimensions must match");
    
    match simd_level() {  // Cached runtime detection
        SimdLevel::Avx512 => unsafe { dot_product_avx512(a, b) },
        // ...
    }
}
```

**Forbidden Scenarios**:
- Calling any target-featured function without runtime feature detection
- Passing slices of different lengths
- Using aligned load intrinsics on potentially unaligned data

### Module: `crates/velesdb-core/src/index/trigram/simd.rs`

**Functions**:
- `extract_trigrams_avx2_inner()`
- `extract_trigrams_avx512_inner()`

**Invariants**:
1. Runtime feature detection before unsafe call
2. Bounds checking: `i + 34 <= len` before 32-byte access
3. Prefetch addresses are within allocated buffer

### Module: `crates/velesdb-core/src/internal_bench.rs`

**Functions**: `cosine_avx2_2acc()`, `cosine_avx2_4acc()`, `cosine_avx512()` —
hidden bench-only helpers that call the AVX2/AVX-512 cosine kernels directly
(bypassing the dispatcher) for internal performance comparisons.

**Invariants**:
1. Each helper checks `is_x86_feature_detected!("avx2")` + `"fma"` (or
   `"avx512f"`) immediately before the unsafe call and returns `None` when the
   feature is absent
2. The called kernels are the same `#[target_feature]` functions audited in
   the `x86_avx2/` and `x86_avx512.rs` sections above; slice-length contracts
   are identical
3. The module is compiled into the production crate (`pub mod internal_bench`)
   but is only reachable from benchmark harnesses

### RaBitQ SIMD (Binary Hamming Distance)

**Module**: `crates/velesdb-core/src/simd_native/x86_avx512/hamming_jaccard.rs`
(binary Hamming kernels; dispatched from `simd_native/dispatch/hamming.rs`.
The `quantization/rabitq*.rs` files contain no `unsafe`.)

**Function**: `hamming_binary_avx512_vpopcntdq()`

Uses `_mm512_popcnt_epi64` to compute Hamming distance on 512-bit binary
vectors. This instruction is available on Ice Lake+ (Intel) and Zen4+ (AMD)
processors with the AVX-512 VPOPCNTDQ extension.

**Invariants**:
1. Runtime feature detection via `has_avx512vpopcntdq()` ALWAYS precedes
   the unsafe call
2. `#[target_feature(enable = "avx512f,avx512vpopcntdq")]` enforces CPU
   feature requirement at the function level
3. Input binary vectors have matching lengths (asserted before unsafe call)
4. `// SAFETY:` comments present on all unsafe SIMD blocks

**Fallback**: Scalar popcount loop that iterates `u64` words and sums
`count_ones()`. This path is always safe and requires no CPU feature gates.

**Why It's Sound**:
```rust
// Public API checks feature before dispatching
if has_avx512vpopcntdq() {
    // SAFETY: Feature detection confirmed AVX-512 VPOPCNTDQ support.
    // Input slices have equal length (asserted above).
    unsafe { hamming_binary_avx512_vpopcntdq(a, b) }
} else {
    hamming_binary_scalar(a, b)  // Always-safe fallback
}
```

**Forbidden Scenarios**:
- Calling `hamming_binary_avx512_vpopcntdq` without checking
  `has_avx512vpopcntdq()`
- Passing binary vectors of different lengths

### Prefetch Instructions

**Module**: `crates/velesdb-core/src/perf_optimizations.rs`

**Function**: `ContiguousVectors::prefetch(node_id)`

Issues software prefetch hints (`_mm_prefetch` with `_MM_HINT_T0`) to bring
neighbor vector data into L1 cache before it is needed during HNSW search.

**Invariants**:
1. Prefetch to an invalid or out-of-bounds address is architecturally a
   no-op on x86 (Intel SDM Vol. 2, Section 4.3 "PREFETCHh": "A PREFETCHh
   instruction is treated as a NOP if the memory address points to a
   non-cacheable memory region")
2. Prefetch count is bounded by the HNSW neighbor list size (M=16..64),
   so the number of prefetch instructions per search step is small and
   predictable
3. No memory faults, no side effects beyond cache line fills

**Why It's Sound**:
```rust
// SAFETY: _mm_prefetch is a hint instruction that cannot fault.
// Even if node_id is out of bounds, the prefetch address is simply
// ignored by the CPU. No memory access occurs — only a cache hint.
unsafe {
    _mm_prefetch(ptr.cast::<i8>(), _MM_HINT_T0);
}
```

**Forbidden Scenarios**:
- None: prefetch is architecturally safe for any address on x86. However,
  callers should still prefer valid addresses for meaningful cache benefit.

---

## Memory Allocation

### Module: `crates/velesdb-core/src/perf_optimizations.rs`

**Struct**: `ContiguousVectors`

**Invariants** (documented in code as EPIC-032/US-002):
1. `data` is always non-null (enforced by `NonNull<f32>`)
2. `data` points to memory allocated with 64-byte alignment
3. `capacity * dimension * sizeof(f32)` bytes are always allocated
4. `count <= capacity` is always maintained
5. (#899) All offset/capacity arithmetic (`index * dimension`, `capacity * 2`,
   `ensure_capacity(index + 1)`) uses `checked_mul`/`checked_add`. An overflow
   returns an error instead of wrapping, so a crafted index can no longer wrap
   an offset to a small value and drive an out-of-bounds `copy_nonoverlapping`
   write in release builds.

**Why It's Sound**:
```rust
// NonNull guarantees non-null at type level
let data = NonNull::new(ptr.cast::<f32>())
    .expect("Failed to allocate: out of memory");

// Bounds checked before access
pub fn get(&self, index: usize) -> Option<&[f32]> {
    if index >= self.count {
        return None;
    }
    // SAFETY: Index is within bounds (checked above)
    Some(unsafe { std::slice::from_raw_parts(...) })
}
```

**Send/Sync Implementation**:
```rust
// SAFETY: ContiguousVectors owns its data and doesn't share mutable access
unsafe impl Send for ContiguousVectors {}
unsafe impl Sync for ContiguousVectors {}
```

This is sound because:
- Single owner (no aliasing)
- No interior mutability without `&mut self`
- Memory is not thread-local

### Module: `crates/velesdb-core/src/contiguous_ops.rs`

**Struct**: `ContiguousVectors` (impl block — extends `perf_optimizations.rs`)

**Critical Operations**:
1. `reorder()` - In-place permutation of the live vectors through
   `live_flat_mut()`, one `slice::from_raw_parts_mut` over the arena; nothing
   is allocated or copied out of place
2. `Drop for ContiguousVectors` - Deallocates a heap-backed buffer via
   `dealloc`

**Invariants**:
1. `new_order` is validated as a bijection on `0..count`
   (`validate_permutation`) before any vector moves, so the permutation only
   swaps slots that exist and loses none
2. `live_flat_mut()` spans `count * dimension` f32s, and
   `count <= capacity`, so the slice stays inside the allocation; `&mut self`
   excludes any other live reference to those bytes
3. `Drop::drop` returns before touching the allocator unless the backing is
   the heap: a file-mapped arena's bytes belong to the mapping and are released
   by dropping `backing` (#2112)
4. `Drop::drop` uses the `NonNull` invariant (pointer is always non-null) and
   recomputes the layout the buffer was allocated with

**Why It's Sound**:
```rust
// SAFETY: `data` addresses `capacity * dimension` initialized f32s;
// `total = count * dimension <= capacity * dimension`; `&mut self` excludes
// any other live reference to these bytes for the slice's lifetime.
unsafe { std::slice::from_raw_parts_mut(self.data.as_ptr(), total) }

// Drop (heap backing only): data was allocated with this layout, is non-null.
unsafe { dealloc(self.data.as_ptr().cast::<u8>(), layout); }
```

### Module: `crates/velesdb-core/src/contiguous_resize.rs`

**Struct**: `ContiguousVectors` (impl block — capacity growth path)

**Critical Operations**:
1. `alloc_and_copy()` - allocates the new buffer via `AllocGuard::new_zeroed`
   and migrates existing vectors with `ptr::copy_nonoverlapping`
2. Resize epilogue - `dealloc` of the old buffer after the copy succeeds

**Invariants**:
1. Source (`src`) and destination (`new_data`) are distinct allocations, so
   `copy_nonoverlapping` never aliases; both are `NonNull` and 64-byte aligned
   by `Self::layout`
2. `copy_size = count * dimension` is bounded by the old allocation
   (`count <= capacity`) and by the new layout (`new_capacity > capacity`)
3. `AllocGuard` provides panic-safety: if the copy panics, the guard frees the
   new buffer; ownership transfers via `guard.into_raw()` only after success
4. The old buffer is deallocated with the layout it was allocated with
   (`old_layout` recomputed from `dimension`/`capacity`), and only after
   `self.data` is about to be replaced — state update is all-or-nothing

### Module: `crates/velesdb-core/src/alloc_guard.rs`

**Struct**: `AllocGuard` - RAII guard for raw allocations

**Invariants**:
1. `ptr` is either valid or `owns_memory = false`
2. `layout` matches the allocation
3. Drop deallocates if and only if `owns_memory = true`
4. (#899) `new`/`new_zeroed` return `None` when `layout.size()` exceeds the
   process-wide per-allocation ceiling (`DEFAULT_ALLOC_BYTE_LIMIT`, **1 TiB**;
   configurable via `set_alloc_byte_limit`). This is a deliberately high
   *backstop* against pathological/attacker-controlled or arithmetic-wrapped
   sizes — far above any single contiguous buffer VelesDB legitimately
   allocates, so it never rejects a real index. It is threaded through the
   `ContiguousVectors` construct / resize allocation paths plus the
   `check_alloc_bound` pre-check. It does not affect soundness of the RAII
   guarantee; it only narrows which requests reach the system allocator.
   Primary defense against untrusted sizes remains the per-artifact load-time
   validation (file-length-bounded counts, see below) — `AllocGuard` only
   catches whatever slips past those local checks.

**Why It's Sound**:
```rust
impl Drop for AllocGuard {
    fn drop(&mut self) {
        if self.owns_memory {
            // SAFETY: ptr was allocated with self.layout and we own it
            unsafe { dealloc(self.ptr.as_ptr(), self.layout); }
        }
    }
}

// SAFETY: Raw memory has no thread affinity
unsafe impl Send for AllocGuard {}
// NOT Sync - concurrent access to raw memory is unsafe
```

---

## Memory-Mapped I/O

### Module: `crates/velesdb-core/src/storage/mmap.rs`

**Critical Operations**:
1. `MmapMut::map_mut()` - Creates memory mapping
2. `ensure_capacity()` - Resizes the mmap (remap)
3. `retrieve_ref()` - Returns a `VectorSliceGuard`, a guarded slice into the
   mmap

**Invariants**:
1. File is always `set_len()` before mapping
2. Mmap is flushed before unmap/remap
3. Epoch counter invalidates guards after remap
4. Offsets are always 4-byte aligned (f32)

**Why It's Sound**:
```rust
// SAFETY: data_file is a valid, open file with set_len() called
let mmap = unsafe { MmapMut::map_mut(&data_file)? };

// Remap with epoch invalidation
*mmap = unsafe { MmapMut::map_mut(&self.data_file)? };
self.remap_epoch.fetch_add(1, Ordering::Release);  // Invalidate old guards
```

**Forbidden Scenarios**:
- ❌ Accessing mmap after resize without re-acquiring guard
- ❌ Creating mapping for file with size 0
- ❌ Using guard after epoch mismatch

### Module: `crates/velesdb-core/src/storage/mmap_capacity.rs`

**Function**: `MmapStorage::ensure_capacity()`

**Critical Operation**: Remaps the memory-mapped file after resizing via
`unsafe { MmapMut::map_mut(&self.data_file)? }`.

**Invariants**:
1. `data_file.set_len(new_len)` is called BEFORE remapping, ensuring the file
   is large enough for the new mapping
2. Old mmap is flushed before remap (`mmap.flush()`)
3. Epoch counter is incremented after remap to invalidate stale guards
4. Write lock on `self.mmap` is held during the entire resize operation

**Why It's Sound**:
```rust
self.data_file.set_len(new_len)?;
// SAFETY: data_file has been resized with set_len(new_len) above.
// - Condition 1: File was resized to new_len before remapping.
// - Condition 2: Old mmap is dropped when we assign the new one.
// - Condition 3: File remains open with read+write permissions.
*mmap = unsafe { MmapMut::map_mut(&self.data_file)? };
self.remap_epoch.fetch_add(1, Ordering::Release);
```

### Module: `crates/velesdb-core/src/storage/mmap/wal_replay.rs`

**Struct**: `ReplayTarget` — grows the mmap during CRC-framed WAL replay so
recovered vectors extending past the last flushed size are not dropped.

**Critical Operation**: `ensure_capacity()` remaps via
`unsafe { MmapMut::map_mut(self.data_file)? }` after growing the backing file.

**Invariants**:
1. `data_file.set_len(new_len)` is called BEFORE remapping
   (`new_len = required_len + MIN_GROWTH`, mirroring the live growth floor),
   so the file fully covers the new mapping range
2. The old mmap is flushed (`mmap.flush()`) before the remap and dropped on
   assignment
3. `data_file` is the read+write handle that owns the file; replay runs during
   `Collection::open`, before any concurrent reader exists, so no guard/epoch
   coordination is needed on this path

**Why It's Sound**:
```rust
self.data_file.set_len(new_len)?;
// SAFETY: `set_len(new_len)` resized the backing file to fully cover the
// mapping range before remapping; the old mapping is dropped on assign.
*self.mmap = unsafe { MmapMut::map_mut(self.data_file)? };
```

### Module: `crates/velesdb-core/src/storage/guard.rs`

**Struct**: `VectorSliceGuard` - Safe wrapper for mmap slices

**Invariants**:
1. Holds `RwLockReadGuard` - prevents concurrent remap
2. `epoch_at_creation == current_epoch` must hold for access
3. Pointer derived from guard, valid for guard's lifetime

**Why Send+Sync Is Sound**:
```rust
// SAFETY: VectorSliceGuard is Send+Sync because:
// 1. Underlying data is in memory-mapped file (shared memory)
// 2. RwLockReadGuard ensures exclusive read access
// 3. Pointer is derived from guard, valid for its lifetime
// 4. Epoch check prevents access after remap
// 5. Data is read-only
unsafe impl Send for VectorSliceGuard<'_> {}
unsafe impl Sync for VectorSliceGuard<'_> {}
```

**Additional invariant — `parking_lot` features must stay off**: the `Send`
impl moves a `parking_lot::RwLockReadGuard<'a, MmapMut>` across threads. This is
sound **only** because the workspace enables no `parking_lot` features. With
`deadlock_detection` or `send_guard` enabled, a `RwLockReadGuard` carries
per-thread bookkeeping that is corrupted when the guard is released on a thread
other than the one that acquired it. Do not enable either feature without
revisiting this impl. (Verified: no `Cargo.toml` in the workspace enables a
`parking_lot` feature — every dependant pins the bare `parking_lot = "0.12"` /
version-only form, and `velesdb-core`'s `[dependencies.parking_lot]` table
declares `version` only.)

### Module: `crates/velesdb-core/src/contiguous_file_arena.rs`

**Struct**: `FileArena` — the file mapping behind a file-backed
`ContiguousVectors` buffer (compiled with `persistence` only). The arena *is*
the file: the f32 region starts `DATA_OFFSET` (4096) bytes into the mapping.

**Unsafe operations**:
1. `map()` — `MmapOptions::new().len(len).map_mut(file)`
2. `derive_data_ptr()` — `map.as_mut_ptr().add(DATA_OFFSET)`, cast to
   `NonNull<f32>` and cached in `data`
3. `evict()` — `unchecked_advise(UncheckedAdvice::DontNeed)` over the arena's
   own mapping (Unix only)
4. `unsafe impl Send for FileArena` and `unsafe impl Sync for FileArena`

**Invariants**:
1. **One arena per file.** `from_file` takes an exclusive advisory lock
   (`fs2::FileExt::try_lock_exclusive`) before anything else and fails with
   `WouldBlock` when another holder has it. Two arenas over one path would be
   two `&mut [f32]` views of the same bytes, so this lock is what the
   `Send`/`Sync` impls here and on `ContiguousVectors` rest on. Nothing that
   alters the file runs before it: `create` opens with `truncate(false)` and
   the discard happens in `size_locked_file`, under the lock.
2. **The file covers the mapping.** `size_locked_file` brings the file to
   `DATA_OFFSET + byte_len` with `fs2::FileExt::allocate` before `map` runs,
   and the type only ever grows the file. Blocks are reserved up front, so a
   full disk is an `io::Error` at that call and not a `SIGBUS` on a later
   store. `total_len` refuses a length that overflows `usize`.
3. **The data pointer is in bounds and aligned.** `derive_data_ptr` checks
   `map.len() >= DATA_OFFSET` before the `add`; the base of a mapping is
   page-aligned and `DATA_OFFSET` is one page, so the pointer satisfies the
   alignment `slice::from_raw_parts::<f32>` requires.
4. **Moving the arena does not move the bytes.** The mapping's address belongs
   to the kernel, so the `NonNull<f32>` that `ContiguousVectors` holds stays
   valid when the `FileArena` it owns is moved.
5. **`grow` never leaves a dangling pointer.** The file is extended and the
   replacement mapping established first; `self.data` is pointed at the new
   mapping before `self.map` is replaced, and an error at any step leaves the
   arena unchanged.
6. **`&self` does not write.** Shared references reach `data_ptr`, `flush`,
   `evict` and `path`. `evict` flushes, then discards resident pages that the
   kernel repopulates from the page cache of the same file, so a slice derived
   from the mapping reads back what it read before. `grow` takes `&mut self`.

**Why It's Sound**:
```rust
// SAFETY: `add` requires the result to stay inside the allocation.
// - Condition 1: the length check above proves `DATA_OFFSET` is within
//   the mapping.
// - Condition 2: `as_mut_ptr` returns the mapping's base, which is
//   non-null and page-aligned, so the offset pointer is non-null and
//   at least 4096-byte aligned.
let ptr = unsafe { map.as_mut_ptr().add(DATA_OFFSET) };
```

**Limits stated by the module**: the mapped bytes are native-endian f32, so an
arena file is not portable between targets of different endianness; and no CI
job runs this crate's tests on Windows, where the grow ordering is the one
`MmapStorage::ensure_capacity` uses.

---

## Pointer Operations

### Module: `crates/velesdb-core/src/storage/vector_bytes.rs`

**Functions**:
- `vector_to_bytes()` - `&[f32]` → `&[u8]`
- `bytes_to_vector()` - `&[u8]` → `Vec<f32>`

**Invariants**:
1. f32 has no invalid bit patterns
2. Slice layout is well-defined and contiguous
3. Lifetime of output tied to input (for `vector_to_bytes`)
4. `bytes.len() >= dimension * 4` (asserted for `bytes_to_vector`)

**Why It's Sound**:
```rust
// SAFETY: f32 has no invalid bit patterns, slice is contiguous
pub(super) fn vector_to_bytes(vector: &[f32]) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            vector.as_ptr().cast::<u8>(),
            std::mem::size_of_val(vector)
        )
    }
}

// Copy-based conversion - safe for any alignment
pub(super) fn bytes_to_vector(bytes: &[u8], dimension: usize) -> Vec<f32> {
    assert!(bytes.len() >= dimension * std::mem::size_of::<f32>());
    let mut vector = vec![0.0f32; dimension];
    // SAFETY: bounds verified above, copy_nonoverlapping doesn't require alignment
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), vector.as_mut_ptr().cast::<u8>(), ...);
    }
    vector
}
```

### Module: `crates/velesdb-core/src/storage/compaction.rs`

**Platform-Specific Operations**:
- `punch_hole_linux()` - `fallocate` with `FALLOC_FL_PUNCH_HOLE`
- `punch_hole_windows()` - `FSCTL_SET_ZERO_DATA`

**Invariants**:
1. File descriptor/handle is valid (from `std::fs::File`)
2. Syscall parameters are bounds-checked
3. Fallback exists if filesystem doesn't support operation

**Why It's Sound**:
```rust
// SAFETY: fallocate is a valid syscall, fd is a valid file descriptor
let ret = unsafe { libc::fallocate(fd, mode, offset as libc::off_t, len as libc::off_t) };
```

### Module: `crates/velesdb-core/src/storage/append_log.rs`

**Function**: `truncate_append_file()`, Windows build only (`#[cfg(windows)]`).
The other targets call `File::set_len` and hold no `unsafe` here. It is
reached from `AppendLog::cut_back`, which takes a refused batch off the end of
the vector or the payload WAL, and from the cuts of an open and a compaction.

**Unsafe operations**:
1. `ReOpenFile(file.as_raw_handle(), GENERIC_WRITE, …)` — an append-only
   Windows handle has no right to resize its file, so the same file is
   reopened by handle with write access; by handle, so that a path moved or
   replaced in the meantime cannot redirect the repair
2. `std::fs::File::from_raw_handle(handle)` on the handle `ReOpenFile` returned

**Invariants**:
1. The `&File` borrow keeps the source handle open for the whole call
2. The result is compared with `INVALID_HANDLE_VALUE` and the function returns
   `io::Error::last_os_error()` before the handle is wrapped
3. `from_raw_handle` receives a handle nothing else owns: `ReOpenFile` creates
   a new one, and the `File` built from it closes it when `set_len` returns,
   on success and on failure

**Why It's Sound**:
```rust
// SAFETY: from_raw_handle takes sole ownership of a valid file handle.
// - ReOpenFile returned a fresh handle and its failure sentinel was checked.
let repair_file = unsafe { std::fs::File::from_raw_handle(handle) };
repair_file.set_len(len)
```

---

## HNSW Graph Unsafe Operations

### Unchecked Vector Access: `neighbors.rs`, `search.rs`, `search_state.rs`

**Modules**:
- `crates/velesdb-core/src/index/hnsw/native/graph/neighbors.rs`
- `crates/velesdb-core/src/index/hnsw/native/graph/search.rs`
- `crates/velesdb-core/src/index/hnsw/native/graph/search_state.rs`

**Operation**: `vectors.get_unchecked(node_id)` on `ContiguousVectors`

These three files form the HNSW search and neighbor selection hot path. They
use `get_unchecked` to eliminate bounds checks on vector access during graph
traversal, where the node IDs are guaranteed valid by construction.

**Invariants**:
1. Every `node_id` passed to `get_unchecked` was obtained from the graph's
   neighbor lists, which only contain IDs of successfully inserted nodes
2. `ContiguousVectors` stores vectors at indices assigned by the monotonic
   counter in `NativeHnsw.count` - a node is inserted into vectors BEFORE
   it appears in any neighbor list
3. Vectors are never removed from `ContiguousVectors` during the lifetime
   of a search (vectors outlive graph references)
4. (#894) For a graph loaded from disk — the untrusted-input path — invariant 1
   is upheld by **load-time validation** in `index/hnsw/native/graph_io.rs`:
   the header `count_check` must equal the vector count, `entry_point < count`,
   and every neighbor ID is checked `< count` before being stored in a layer.
   A file violating any of these is rejected with `InvalidData` at load, so no
   out-of-range ID ever reaches `get_unchecked` on the search hot path (the
   release-mode OOB read class is closed at the source).

**Usage in `neighbors.rs`** (neighbor selection with VAMANA diversification):
```rust
// SAFETY: candidate_id is a valid node_id from search results,
// which only contains IDs of successfully inserted nodes.
let candidate_vec = unsafe { vectors.get_unchecked(candidate_id) };
```

**Usage in `search.rs`** (greedy descent + layer search):
```rust
// SAFETY: entry/neighbor is a valid node_id from entry_point or
// the graph's neighbor list, always IDs of inserted nodes.
let entry_vec = unsafe { vectors.get_unchecked(entry) };
let neighbor_vec = unsafe { vectors.get_unchecked(neighbor) };
```

**Usage in `search_state.rs`** (batch neighbor gathering):
```rust
// SAFETY: neighbor is a valid node_id from the graph's neighbor list,
// only containing IDs of successfully inserted nodes.
let vec = unsafe { vectors.get_unchecked(neighbor) };
```

**Forbidden Scenarios**:
- Using `get_unchecked` with user-provided IDs (must go through mappings first)
- Accessing vectors after a vacuum/rebuild (stale indices)
- Using `get_unchecked` outside the vectors+layers read lock scope

### Drop Order: `index/mod.rs` and `vacuum.rs`

**Modules**:
- `crates/velesdb-core/src/index/hnsw/index/mod.rs`
- `crates/velesdb-core/src/index/hnsw/index/vacuum.rs`

**Operation**: `ManuallyDrop::drop(&mut *inner_guard)`

`HnswIndex` wraps its `HnswInner` in `ManuallyDrop` to enforce a drop-order
invariant: `inner` (the HNSW graph) must be dropped BEFORE `io_holder` (reserved
for future disk-backed backends that may own borrowed data).

**Invariants (`Drop for HnswIndex`)**:
1. `inner` is wrapped in `ManuallyDrop` to suppress automatic drop
2. Write lock guarantees exclusive access during drop (no concurrent readers)
3. `Drop::drop` is the only call site for `ManuallyDrop::drop` on `inner`
4. `io_holder` field is declared AFTER `inner` (enforced by `test_field_order_io_holder_after_inner`)

**Invariants (`vacuum()`)**:
1. Exclusive write lock is held on `inner_guard` during the swap
2. `ManuallyDrop::drop` is called exactly once before replacement
3. The old value is immediately replaced with `ManuallyDrop::new(new_inner)`

**Why It's Sound**:
```rust
// Drop impl:
// SAFETY: ManuallyDrop::drop requires exclusive ownership and a single call.
// - Condition 1: Write lock guarantees no concurrent access.
// - Condition 2: This Drop impl is the only site that calls ManuallyDrop::drop.
unsafe { ManuallyDrop::drop(&mut *self.inner.write()); }

// Vacuum:
// SAFETY: We hold exclusive write lock. Called exactly once before replacement.
unsafe { ManuallyDrop::drop(&mut *inner_guard); }
*inner_guard = ManuallyDrop::new(new_inner);
```

### Send/Sync: no manual impl in the HNSW types

`NativeHnswInner` (`index/hnsw/native_inner.rs`) carries no `unsafe impl`. Every
field is lock- or atomic-protected or itself `Send + Sync`; its only raw
pointer lives in `ContiguousVectors`, whose own impls are justified under
[Memory Allocation](#memory-allocation). The module holds a compile-time
assertion in their place, as `DistanceEngine` does:

```rust
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<NativeHnswInner>();
};
```

A field that is not `Send + Sync` therefore breaks the build at that line,
where an unconditional `unsafe impl` would have hidden it.

The manual impls of the tree are four, each justified with its module:
`ContiguousVectors` (`perf_optimizations.rs`), `AllocGuard` (`alloc_guard.rs`,
`Send` only), `VectorSliceGuard` (`storage/guard.rs`) and `FileArena`
(`contiguous_file_arena.rs`).

---

## Concurrency

### Atomic Operations

**Used In**: `storage/mmap.rs`, `perf_optimizations.rs`, `index/hnsw/native/graph/`

**Pattern 1**: Epoch-based invalidation
```rust
// Writer side (during remap)
self.remap_epoch.fetch_add(1, Ordering::Release);

// Reader side (in guard)
let current = self.epoch_ptr.load(Ordering::Acquire);
assert!(current == self.epoch_at_creation, "Mmap was remapped");
```

**Why It's Sound**:
- Release/Acquire ordering ensures visibility
- Guard panics if epoch mismatches (fail-safe)
- No data race: old pointers are never dereferenced after epoch change

**Pattern 2**: entry-point moves under the promotion lock (HNSW)

`NativeHnsw` stores `entry_point` and `max_layer` as `AtomicUsize`, which
searches load without a lock. Every write takes `promotion: Mutex<()>`
(rank 8, before `vectors`): the first claim of an empty graph, each
promotion together with the anchor reparenting that follows it, and the
renumbering `reorder_for_locality` applies (#2259).

```rust
// First insert: under the lock, CAS from NO_ENTRY_POINT, then set max_layer
self.entry_point.compare_exchange(
    NO_ENTRY_POINT, node_id, Ordering::AcqRel, Ordering::Acquire
);
// Layer promotion: under the lock, check again, store max_layer, swap the
// entry point, then reparent the anchor tree
self.max_layer.store(node_layer, Ordering::Release);
let previous = self.entry_point.swap(node_id, Ordering::AcqRel);
self.reparent_entry_point(previous, node_id);
```

**Why It's Sound**:
- Writers are serialized, so two promotions never interleave: the later one
  cannot clear the anchor the earlier one has just given its node, which
  would strand the tree below it.
- AcqRel on the CAS and the swap makes the new entry point visible to every
  later Acquire load.
- The transient window between the `max_layer` store and the swap is safe:
  readers seeing the old entry point at the new max layer encounter empty
  neighbor lists and perform a no-op descent.
- A node at or below the maximum layer, the common case, returns before
  taking the lock; promotion occurs O(log_M(N)) times per index lifetime.

### HNSW Slot Allocation

**Module**: `crates/velesdb-core/src/index/hnsw/sharded_mappings.rs`, `crates/velesdb-core/src/index/hnsw/native_inner.rs`, `crates/velesdb-core/src/index/hnsw/index/batch.rs`, `crates/velesdb-core/src/index/hnsw/direct_writer.rs`, `crates/velesdb-core/src/index/hnsw/upsert.rs`, `crates/velesdb-core/src/index/hnsw/index/mod.rs`, `crates/velesdb-core/src/index/hnsw/native_index.rs`, `crates/velesdb-core/src/index/hnsw/index/vacuum.rs`, `crates/velesdb-core/src/collection/streaming/async_index_builder.rs`

A slot is an index into the graph's `ContiguousVectors`, and the arena is
its only allocator: a slot exists once a vector has been pushed into it, and
the push returns it. Every insert path — single, batch, the vacuum rebuild
and the bulk path's direct writer — places the vector first and then maps
the id to the slot it got (`ShardedMappings::assign`). Nothing predicts a
slot.

1. **Validate dimensions** — every vector of a batch is checked before the
   graph sees any, so a mismatch leaves the index untouched.
2. **Place** (`place`, `place_parallel`, and `place_unlinked` for the
   direct writer) — the arena appends under its own lock and returns each
   slot as a `Placed` token, in input order.
3. **Assign** — each id is mapped to its slot. An id that was already
   mapped leaves its old slot behind as a tombstone; an id repeated within
   a batch ends on its last occurrence.

The direct writer's slots are linked later, where they are, and nothing
places them again (#2264). The async builder queues their ids, not their
vectors, and its drain (`HnswIndex::link_placed`) resolves each id to its
slot under the read guard. It skips an id deleted since and a slot already
linked — the id was upserted through the graph since, or a `vacuum` rebuilt
the graph with it — and links an id queued twice once, at the slot of its
last write. An index with its exact-distance features off gives the direct
writer no slot to fill; the builder then places those vectors itself.

**Invariant**: a mapping only ever names a slot that already holds that
id's vector, so two writers — a bulk load's direct writer and a single
upsert, say — cannot hand one slot to two ids. Debug builds check part of
it in `assign`: a slot whose reverse entry names another id panics before
either map changes.

**Invariant**: the index read guard is held from placement to assignment.
`reorder_for_locality` and `vacuum` renumber slots under the write lock, so
no slot can move between the push that returned it and the mapping that
names it; `vacuum` rebuilds the mappings before it releases that lock.
`assign` takes the `Placed` token a placement returns, never a bare slot,
and the token borrows the guard the placement ran under: releasing that
guard before the slot is mapped does not compile (E0505). Placements mint
the token; outside tests (`Placed::for_test`) the one exception is
`Placed::installed`, which `vacuum` uses for its rebuilt graph: it makes a
token from a bare slot under a write guard and trusts its caller that the
slot is that graph's. The token ties a mapping to a guard's lifetime, not to
a particular index; each call site keeps an index's guard and its mappings
together.

**Invariant**: `remove` holds the index read guard across its two map
writes: `soft_delete` borrows the graph, so releasing the guard first does
not compile. `reorder_for_locality` re-maps under the write guard by
snapshotting the forward map, clearing both maps and reinserting: one
overlapping a delete could map the deleted id again, and one between its
two writes could erase the reverse entry of the id that took its slot.
`vacuum` re-maps under the write guard too, so no delete lands inside its
re-map either. As with `Placed`, the borrow proves a borrow of some graph
(through its guard, for an index's own), not that it is this index's graph:
each call site keeps an index's guard and its mappings together.

**Invariant**: a write made while `vacuum` rebuilds survives its swap
(#2262). `vacuum` snapshots each live id with its slot under a read guard,
rebuilds without one, copies the writes made meanwhile into the new graph in
catch-up rounds that hold a read guard only to list them and copy their
vectors out, then re-maps under the write guard from the mappings as they
stand, not from the snapshot. An id still on the slot its vector was read
from, by the snapshot or a catch-up round, takes the slot that vector got in
the new graph. An id on any other slot was inserted or upserted since: its
vector is copied from the old graph into the new one, one insert at a time,
before the old graph is dropped. No rayon work runs under the write guard: a
rayon worker parked on the index lock by a batch search cannot run it, and a
vacuum that waited on one hung. A snapshot id no longer mapped was
deleted since, and stays deleted; its node in the new graph is a tombstone,
and counted as one: the re-map sets `next_idx` to the new graph's slot count,
so `tombstone_count`, which is what triggers a vacuum, counts every slot no id
names, wherever it falls. "Still on its snapshot slot" means "untouched"
because the arena never hands a slot out twice and nothing renumbers
meanwhile: `vacuum` and `reorder_for_locality` share a maintenance lock, taken
before the index lock and never by a writer or a save. The rebuild reads M,
`ef_construction` and alpha from the graph it replaces, so a vacuum keeps the
parameters the index was built with, and a save after it persists them.
With no live id the rebuild still runs, into an empty graph, so an index
whose ids are all deleted is left with no tombstone. Tests:
`writes_racing_a_vacuum_survive_it`,
`writes_racing_a_vacuum_of_an_sq8_index_survive_it`,
`deletes_racing_a_vacuum_keep_the_tombstone_count_exact`,
`vacuum_keeps_the_index_parameters` and
`vacuum_of_an_index_with_no_live_id_empties_it` in
`index/hnsw/index_tests.rs`, and
`a_vacuum_carrying_writes_finishes_beside_batch_searches` in
`tests/vacuum_beside_batch_search.rs`.

**Invariant**: a save persists mappings that name only slots of the graph it
persists, each holding the vector of the id that names it (#2262). `save`
copies the mappings under the read guard it dumps the graph under, before the
dump (`persistence::dump_graph`): every slot they name already holds its
vector, the arena only grows while the guard is held, and a renumber needs the
write guard. That ordering is not left to timing to test: the dump carries a
window on its far side, and
`a_write_in_the_save_window_never_names_a_slot_the_graph_lacks` writes into
it. With the copy first the write is named by nobody; with the copy moved
after the dump the same write is named by the mappings and absent from the
graph, and the reload refuses it. The copy reads the forward map once and derives the reverse map
from it, so the two agree while writers run. The persisted `next_idx` is the
slot count the dump wrote, so a slot placed after the copy, which no saved id
names, reloads as a tombstone. The graph's own dump holds the arena's read
guard across its vectors file and its graph file, in the declared order
(vectors, then layers): no node is pushed in between, so the graph file names
no node the vectors file lacks. Saves of one index run one at a time, under
a lock of their own that `vacuum` never takes: two at once into one
directory read the same generation and stamped it over each other's files.
`HnswIndex` and `NativeHnswIndex` each hold that lock -- the second was
missed at first, and the invariant is stated of saves, not of one of the two
wrappers over the same files. Tests:
`writes_racing_a_save_reload_consistent`,
`a_write_in_the_save_window_never_names_a_slot_the_graph_lacks`,
`batch_inserts_racing_a_save_reload_consistent`,
`a_save_racing_a_vacuum_reloads_consistent`,
`saves_racing_into_one_directory_reload_consistent` and
`native_saves_racing_into_one_directory_reload_consistent`.

**Invariant**: a refused vector or batch maps nothing, so there is nothing
to roll back. A batch the graph refuses part-way leaves the nodes it already
placed unmapped, as tombstones `vacuum` reclaims.

**Why it used to be otherwise (#2246)**: the mappings kept a counter of
their own. They predicted a slot at registration, the graph pushed wherever
the arena was, and a reconcile step corrected the mapping afterwards; the
direct writer wrote at the predicted slot and never reconciled. With a bulk
load and single upserts running together the two counters diverged, and
each of three runs of `tests/concurrent_bulk_slots.rs` lost 611 to 645 of
6 400 ids — unfindable even by an exhaustive scan, or answering with
another id's vector.

**Cross-reference**: The `Collection`-level pipeline (`crud.rs`:
`batch_store_all` -> `per_point_updates`, then `crud_indexing.rs`:
`bulk_index_or_defer`) calls `insert_batch_parallel` in its last phase. The
crash recovery implications are documented in
[CONCURRENCY_MODEL.md](CONCURRENCY_MODEL.md#known-limitations).

### HNSW Reachability Anchors

**Module**: `crates/velesdb-core/src/index/hnsw/native/graph/anchors.rs`, `crates/velesdb-core/src/index/hnsw/native/layer.rs`, `crates/velesdb-core/src/index/hnsw/native/graph/neighbors.rs`, `crates/velesdb-core/src/index/hnsw/native/graph/insert.rs`

Every base-layer node other than the entry point records an *anchor*: the
node whose list holds one edge to it that eviction never removes (#2259).
Anchors take four bytes a slot (`AtomicU32`, the width node ids have on
disk), allocated with the base layer.

**Invariant**, outside a promotion: `anchor_of(x) == a` implies `x` is in
`a`'s base-layer list, and `a` is itself anchored or is the entry point,
which has no anchor. The
anchors therefore form a tree rooted at the entry point, and every anchored
node is reachable from it over the base layer. Reachable is the guarantee: a
search starts from where its greedy descent lands and stops on stagnation,
so it still walks that graph approximately.

- **Set and checked under the parent's list lock.** `link_protected` makes
  sure `x` is in `a`'s list and records the anchor inside the same
  `with_neighbors_mut` closure; `evict_most_redundant` scans a list under that
  lock and skips every entry anchored to its owner. An evictor can never see
  the anchor without the edge, nor remove the edge after the anchor.
- **Eviction never removes an anchor edge**: both eviction sites skip every
  entry anchored to the list's owner, so an evictee's anchor, once it has
  one, is another list's edge; a batch mate still connecting gets its own
  from the pass after its chunk. When every entry of a full list is
  protected, `link_protected` places the edge one level down the tree
  instead, in a protected child picked by `spread_protected_child`, so no
  list grows past its cap;
  only after 32 levels would one grow by one. `connect_back_with_pruning`
  skips adding the newcomer to such a list.
- **Every node gets one.** A single insert anchors its node from the first
  anchored node of its own list; a parallel batch anchors each node as soon as
  one of its neighbours is, then retries the rest until a pass adds nothing,
  and links what remains from the entry point. The first insert into an empty
  graph claims the entry point under the promotion lock
  (`claim_first_entry_point`): a
  node that loses that claim, a single insert or a batch's first node,
  connects through the winner.
- **The root moves with the entry point.** A promoted entry point drops its
  own anchor and takes the previous one into its subtree (`reparent_entry_point`),
  under the promotion lock and in the same step as the swap: two promotions
  never interleave their reparenting.
- **Renumbering and loading.** `Layer::remap_ids` moves and renames anchors
  with the lists they describe. A loaded graph rebuilds them as a
  breadth-first tree from the entry point, since they are not persisted, then
  anchors each node that walk missed from its own list: a graph saved before
  #2259 is repaired when it is loaded.

### Interior Mutability Invariants: `RaBitQPrecisionHnsw`

**Module**: `crates/velesdb-core/src/index/hnsw/` (RaBitQ integration)

`RaBitQPrecisionHnsw` uses `RwLock` and `Mutex` for interior mutability of
its quantization state. The following invariants guarantee that no undefined
behavior or data inconsistency can occur:

**State transition invariants**:

| Field | Invariant |
|-------|-----------|
| `rabitq_index` | Transitions from `None` to `Some(Arc<RaBitQIndex>)` exactly once during the lifetime of the struct. Once set, the value is immutable (only read-locked thereafter). |
| `rabitq_store` | Grows monotonically after training. Only `push` operations occur (append-only). No elements are removed or reordered on the hot path. |
| `training_buffer` | Accumulates raw vectors before training. After training completes, the buffer is cleared (`clear()`) and deallocated (`shrink_to_fit()`), reducing to zero capacity. |

**Memory safety invariants**:
- No raw pointer arithmetic exists in the RaBitQ code path. All vector
  access goes through safe `Vec`, `Arc`, and slice APIs.
- The double-check locking pattern in `train_rabitq()` prevents duplicate
  training: the function re-checks `rabitq_index` under a write lock after
  initially observing `None` under a read lock. This ensures exactly-once
  training semantics even under concurrent calls.
- Store-before-index ordering (see [CONCURRENCY_MODEL.md](CONCURRENCY_MODEL.md#quantized-precision-backend-interior-mutability-rabitq-sq8))
  prevents search threads from observing a trained index with an empty store.

**Why It's Sound**:
- `RwLock`/`Mutex` from `parking_lot` never poison, so lock acquisition
  cannot fail.
- The one-time write to `rabitq_index` followed by read-only access is a
  well-established "initialize once, read many" pattern with no data race.
- `rabitq_store` serializes writes via `RwLock::write()`, and each write
  holds the lock for a single `Vec::push`, minimizing contention.

---

## FFI Boundaries

`velesdb-python`, `velesdb-mobile` and `tauri-plugin-velesdb` hold no `unsafe`
in their sources: PyO3, UniFFI and Tauri generate the boundary code. Two
binding crates do.

### WASM (`crates/velesdb-wasm/src/serialization.rs`)

**Pattern**: Byte slice reinterpretation
```rust
// SAFETY: f32 and [u8; 4] have same size, WASM is little-endian
let data_as_bytes: &mut [u8] = unsafe {
    core::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), total_floats * 4)
};
```

**Invariants**:
1. WASM is always little-endian (spec requirement)
2. f32 is 4 bytes, IEEE 754
3. Buffer allocated with correct size before reinterpret

### Node (`crates/velesdb-node/src/tasks.rs`)

The crate root carries `#![deny(unsafe_code)]`; this impl is its one
`#[allow(unsafe_code)]`.

**Pattern**: a trait method that is `unsafe` by signature
```rust
#[allow(unsafe_code)]
impl ToNapiValue for JsonOut {
    // SAFETY: napi's trait-level contract on `to_napi_value` is satisfied by
    // delegating verbatim to `serde_json::Value`; no unsafe op is added here.
    unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
        serde_json::Value::to_napi_value(env, val.0)
    }
}
```

**Why It's Sound**:
- `napi::bindgen_prelude::ToNapiValue` declares `to_napi_value` as an
  `unsafe fn`, so an implementation has to be one
- `JsonOut` is a newtype over `serde_json::Value`, and the body passes `env`
  and the inner value to napi's own implementation for that type without
  touching either: the contract the caller upholds for `JsonOut` is the one it
  upholds for `serde_json::Value`

---

## Soundness Checklist

### For All Unsafe Code

- [ ] All `unsafe fn` have `# Safety` documentation
- [ ] All `unsafe {}` blocks have `// SAFETY:` comments
- [ ] Preconditions are enforced before unsafe operations
- [ ] No undefined behavior with valid inputs
- [ ] Invariants are documented and maintained

### For SIMD

- [ ] Runtime feature detection precedes usage
- [ ] `#[target_feature]` matches the intrinsics used
- [ ] Slice lengths validated before access
- [ ] Fallback path exists for unsupported CPUs

### For Memory Operations

- [ ] Pointers are non-null (use `NonNull` when possible)
- [ ] Alignment requirements documented and enforced
- [ ] Bounds checked before access
- [ ] Lifetimes correctly tied to source data

### For Concurrency

- [ ] Lock ordering documented and consistent
- [ ] Atomic orderings are correct (Release/Acquire pairs)
- [ ] `Send`/`Sync` implementations have safety comments
- [ ] No data races possible

### For FFI

- [ ] Input validation at boundary
- [ ] Panic safety (no unwinding across FFI)
- [ ] Lifetime management documented

---

## References

- [Rustonomicon](https://doc.rust-lang.org/nomicon/)
- [Rust Unsafe Code Guidelines](https://rust-lang.github.io/unsafe-code-guidelines/)

---

*Last updated: 2026-11-03 · Applies to: velesdb-core 8.2.0 (this stamp tracks
the document revision; this revision moves the Hamming/Jaccard/binary-Hamming
kernels into `x86_avx512/hamming_jaccard.rs`. The underlying unsafe audit was
last run in full on
2026-06-12, as stated at the top of this page)*
