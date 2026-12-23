# The HNSW base-layer CSR is rebuilt by readers, amortized, and judged per node

Status: accepted

The flat CSR snapshot of the HNSW base layer (#2075, #2674) is never rebuilt
by a write. A reader rebuilds it once the nodes written since the last build
reach a fixed fraction of the live nodes — the slots up to the highest one
holding a non-empty list, not the capacity the base layer is presized to, nor
the slots a load or an insert merely touched. Whether a read may use the
snapshot is decided node by node, by an epoch stamp each write leaves on its
node under that node's list lock; a write that leaves its list as it was — an
empty slot touched, an edge already present, an eviction that kept the list —
leaves no stamp and dirties nothing.

**Why.** #2674 rebuilt the whole snapshot — O(N + E) — whenever a reader found
64 or more writes pending, and an insert is such a reader: its own traversal
reads layer 0. Every insert records its own neighbour writes, so a run of
sequential inserts rebuilt the snapshot every few inserts and building a
graph became quadratic. The scheduled scalability and SIFT1M benches exceeded
their time limits from the first run after it. A smaller threshold change
would only move the constant: any fixed write count between rebuilds is
quadratic over a growing graph.

The same design also had a freshness race. A rebuild cleared the global dirty
flag when it published, so a write landing on a list the build had already
read, but before the publish, was marked clean while absent from the
snapshot. Per-node stamps remove the flag: no publish ever clears anything,
and a write the build missed carries the new epoch because it acquired the
list lock after the build had opened that epoch and released the list.

**What the literature and the reference implementations do.**

- Construction reads the live, locked adjacency. hnswlib's insert-time
  `searchBaseLayer` takes the per-node `link_list_locks_` mutex for every node
  it expands, while its query-time `searchBaseLayerST` reads the same arrays
  without one; faiss builds under a per-node `LockVector` in
  `HNSW::add_with_locks`. Neither rebuilds any read structure during
  construction. Here an insert's traversal does the same for every node
  written since the last build, and uses the snapshot for the rest.
- A read-optimised immutable structure beside a write path, merged in bulk
  once the writes are large enough to pay for the merge: LLAMA keeps a CSR
  base snapshot plus delta snapshots of later writes; FreshDiskANN keeps a
  read-only graph index plus in-memory delta indices and merges once the
  deltas pass a size threshold. The per-node stamp is the smallest delta that
  works here: the live lists already are the write-optimised side.
- Rebuilding a static structure whole only after a number of updates
  proportional to its size keeps the total rebuild work linear in the
  updates: Overmars's global rebuilding. (Bentley and Saxe's logarithmic
  method, which splits the structure into geometrically sized parts, is not
  what is done here: there is one snapshot.) Each published rebuild waits for
  `live / 8` dirty marks (`CSR_REBUILD_DIRTY_DIVISOR`, floored at
  `CSR_REBUILD_MIN_DIRTY`) — a mark is a node's first write in an epoch, so
  at most one per node per epoch — and copies only the `live` slots, so it
  copies at most `(1 + max degree) * 9` slots per dirty mark that caused it
  — and the first build of a presized layer costs O(live + E), not
  O(capacity). Measuring the presized slot count instead would set the
  threshold at an eighth of the capacity and freeze the snapshot of any graph
  below it. `live` is derived from content: a graph load writes every presized
  slot back, the empty ones included, then resets the CSR state over the
  nodes its lists actually hold before it builds, as `remap_ids` does.
- A build abandoned on a contended list puts its dirty count back once. Its
  copy is not paid for by those writes — they still count toward the next
  attempt — so the bound above covers published builds only. The abandoned
  ones are bounded by the backoff instead: the next attempt waits for another
  threshold's worth of dirtied nodes or a bounded number of refreshes, so
  there is at most one abandoned attempt per window, each copying at most
  O(live + E), and a busy writer does not turn every search into a failed
  copy. Every attempt opens its own epoch, published or abandoned: a node
  written after an abandoned attempt carries that attempt's epoch, older than
  the next one's, so the next published build serves it. (Reusing the
  abandoned epoch instead would publish the snapshot under the very epoch
  those writes were stamped with, and serve none of them until the following
  build.) A build that cannot succeed (an id past `u32`, no epoch left)
  stops the attempts and leaves every read to the lock path; `remap_ids`
  and graph load reset the epochs and stamps under exclusive access, so a
  reordered or reloaded graph builds again.

**What it costs.** Four bytes per live base-layer node for the stamp,
allocated by chunk on a chunk's first write — a chunk no non-empty list ever
reached is never allocated — and one atomic load per expanded node on the read
path. A read-mostly graph reads fewer nodes through their locks than the
rebuild threshold once a refresh has rebuilt: at most an eighth of them, or,
below `8 * CSR_REBUILD_MIN_DIRTY` live nodes, fewer than that floor.
Contention widens that until a build publishes: each consecutive contended
attempt lets up to another eighth of the nodes be dirtied before the next
one, so under persistent contention the unserved fraction keeps growing with
the writes. Reads stay correct throughout — an unserved node is read through
its lock — and once contention ends, the next attempt runs within the backoff
window and serves them again. An insert-only run reads its new nodes through
their locks, as every read did before #2674.

**Evidence.** `index/hnsw/native/graph/csr_freshness_tests.rs`: sequential
inserts perform no rebuild; with a search after every insert the rebuild work
stays under the bound above, per dirty mark and counting every attempt;
snapshot reads equal the locked lists under interleaved and concurrent
inserts and searches, and after a reorder; a graph presized for 100 000 or
2 000 000 nodes keeps all but fewer than the rebuild threshold of its
populated nodes on the snapshot. `index/hnsw/index/csr_refresh_tests.rs`
pins the refresh at the end of every batch, at each search entry and on
load; that a reloaded presized index derives `live`, its stamps and its
first build from its real nodes; and that read-only searches after an ingest
raced by a searcher serve seven eighths of the nodes.
`index/hnsw/native/csr_adjacency_tests.rs`
replays the publish race step by step, pins that nodes written after an
abandoned attempt are served by the next one, and pins the retry, overflow
and reset paths.

**Sources.**

- Y. A. Malkov, D. A. Yashunin, *Efficient and robust approximate nearest
  neighbor search using Hierarchical Navigable Small World graphs*,
  arXiv:1603.09320.
- hnswlib, `hnswlib/hnswalg.h` (`searchBaseLayer`, `searchBaseLayerST`,
  `link_list_locks_`), <https://github.com/nmslib/hnswlib>.
- faiss, `faiss/impl/HNSW.cpp` (`add_with_locks`),
  <https://github.com/facebookresearch/faiss>.
- P. Macko, V. J. Marathe, D. W. Margo, M. I. Seltzer, *LLAMA: Efficient
  graph analytics using Large Multiversioned Arrays*, ICDE 2015, 363–374.
- A. Singh, S. J. Subramanya, R. Krishnaswamy, H. V. Simhadri,
  *FreshDiskANN: A Fast and Accurate Graph-Based ANN Index for Streaming
  Similarity Search*, arXiv:2105.09613.
- M. H. Overmars, *The Design of Dynamic Data Structures*, LNCS 156,
  Springer, 1983.
