# WASM Bundle Optimization (EPIC-053/US-006)

## Overview

This document describes the bundle optimization strategies for `velesdb-wasm`.

## Build Configuration

### Release Build (Optimized)

```bash
wasm-pack build --release --target web
```

The release build enables:
- **wasm-opt -Os**: Size optimization
- **SIMD support**: `--enable-simd` for faster vector operations
- **Dead code elimination**: Automatic tree-shaking

### Development Build (Fast)

```bash
wasm-pack build --dev --target web
```

Development builds skip wasm-opt for faster iteration.

## Bundle Size Targets

| Build | Aspirational target | Measured (9.0.0 development build) | Notes |
|-------|---------------------|-----------------------------------------------|-------|
| Release (gzipped) | < 200 KB | ~948 KiB | Full feature set (VelesQL execution, graph, BM25) outgrew the original vector-only target |
| Release (raw) | < 800 KB | 2.68 MiB | Before compression |
| Dev | N/A | N/A | Speed over size |

> The original targets predate VelesQL-in-WASM and the graph store; they are
> kept as the optimization goal for a future feature-gated "core-only" build.
> The 9.0.0 development build measured ~948 KiB gzipped on 2026-12-04
> with wasm-pack 0.15.0 and Binaryen 117. The build command and artifact
> checksum are recorded in the [9.0.0 qualification results](../../benchmarks/results/qualification_9.0.0.json).

## Tree-Shaking

The package supports tree-shaking via ES modules:

```javascript
// Only imports VectorStore - other modules are tree-shaken
import { VectorStore } from '@wiscale/velesdb-wasm';

// Full import (larger bundle)
import * as velesdb from '@wiscale/velesdb-wasm';
```

## Module Structure

```
velesdb-wasm/
├── VectorStore      # Core vector operations
├── GraphStore       # Knowledge graph
├── GraphPersistence # IndexedDB persistence
├── VelesQL          # Query parser
├── SemanticMemory   # Agent memory
└── graph_worker     # Web Worker support
```

## Lazy Loading

For large applications, consider lazy loading:

```javascript
// Load WASM module on demand
async function initVelesDB() {
  const { default: init, VectorStore } = await import('@wiscale/velesdb-wasm');
  await init();
  return new VectorStore(384, 'cosine');
}
```

## Performance Tips

1. **Use Web Workers** for heavy traversals (see `graph_worker` module)
2. **Batch inserts** with `insert_batch()` instead of individual `insert()`
3. **Reuse VectorStore** instances instead of creating new ones
4. **Pick the storage mode for its results, not its memory**: since 8.0.0 every
   mode keeps f32 vectors and returns core's results for that mode, so `sq8` and
   `binary` no longer save memory in the browser (see the
   [velesdb-wasm README](../../crates/velesdb-wasm/README.md))

## Measuring Bundle Size

```bash
# Build and analyze
wasm-pack build --release --target web
ls -la pkg/*.wasm

# With wasm-opt stats
wasm-opt -Os --print-stack-ir pkg/velesdb_wasm_bg.wasm -o /dev/null
```

## Changelog

| Date | Change |
|------|--------|
| 2026-01-29 | Initial documentation (US-006) |
| 2026-08-08 | Measured sizes aligned with the published npm artifact (~674 KB gzipped, ~2.0 MB raw); version labeling unified |
| 2026-09-02 | Re-measured at 6.0.0 with `wasm-pack build --target web --release`, the command release.yml publishes from, against the artifact (~710 KB gzipped, ~2.0 MB raw): 2114045 bytes raw, 726700 gzipped. The ~674 KB figure dated from 4.0.0 and had drifted 5.4% low; raw is unchanged. wasm-opt must run for the number to mean anything - without it the same tree gives 2294177 raw / 703535 gzipped |
| 2026-12-04 | The 9.0.0 release-profile artifact measured ~948 KiB gzipped and 2.68 MiB raw (971,085 bytes with `gzip -n -6`, 2,810,700 bytes raw). |
