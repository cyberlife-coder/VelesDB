# A filtered NEAR returns every match its LIMIT allows

Status: accepted

A `NEAR … AND <filter> LIMIT k` read returns `min(k, matches)` rows, whatever
the filter's selectivity and whatever `WITH` option it carries. The
oversampling estimate (`compute_oversampled_k`) sizes the first ask of the
index only. While fewer than `k` candidates are accepted and the index has more
to give, the read either asks again or switches to an exact scan of what it can
match — decided after every answer, from what that answer measured:

- **The next ask** is the depth the measured pass rate says `k` needs
  (`Judged::needed`: as many more candidates per missing row as the answer
  judged per accepted row; an answer accepting none rates the filter below one
  in `seen + 1`), and at least `k` deeper than the last. It is never a blind
  doubling.
- **The switch.** The read scans instead when that ask would cost more than the
  scan (`Nearest::next_ask` against `Judged::scan_cost`: each candidate asked
  costs a distance and a payload read; the scan reads each reachable row's
  payload once and scores the rows the filter is estimated to pass), when the
  ask would pass `MAX_ASK`, or after `MAX_ASKS` asks.
- **The scan reads only what the read can match** (`live_exact.rs`). A read
  restricted to a set — a prefilter bitmap, a graph-anchor set
  (`Reach::Within`) — scores the set's members alone. A post-filtered read
  evaluates its filter on each live row's payload first and scores only the
  rows it passes. `EXPLAIN ANALYZE` reports the scan as the executed filter
  strategy (`FilterStrategy::FilterFirstExact`, shown as "filter-first
  (exact scan of the rows the filter passes)").

A walk restricted to the filter's bitmap that answers short no longer settles
the read either: restricted to 6 members among 3 000 points it reached 3, so
the read goes on as any other short read does.

**Why.** The read used to settle once it had judged as many live candidates as
the estimate asked for. Without statistics the estimate takes a filter to pass
half the rows, so a filter passing 6 of 3 000 points returned 2 of 5, or none,
and asking for a higher quality (`mode = 'accurate'`, a larger `ef_search`)
could return fewer rows than the default. Asking for higher quality must never
return fewer rows.

**Prior art.** The switch is the one the literature measures between
post-filtering an approximate search and scanning the passing rows exactly:

- The experimental study of filtered ANN search
  [arXiv:2508.16263](https://arxiv.org/abs/2508.16263): post-filtering is
  efficient when many rows pass, and must expand its search or fall back to a
  scan of the passing rows when few do; the crossover is a selectivity, which
  is what the read measures on each answer.
- ACORN (Patel, Kraft, Guestrin, Zaharia, SIGMOD 2024,
  [arXiv:2403.04871](https://arxiv.org/abs/2403.04871)) frames the two
  baselines this read moves between: pre-filtering, a brute-force scan of the
  passing rows, exact and cheap when few pass; and post-filtering, whose
  recall drops with selectivity. ACORN's own predicate-agnostic graph is not
  what VelesDB builds; only the baselines' cost argument applies here.

So the selectivity is measured, not assumed: a bitmap read knows its set
exactly (`bitmap.len()`); a post-filtered read measures the pass rate on each
answer and sizes the next ask, or switches, from it.

**Cost.** A read that switches pays the scan's cost: a restricted read scores
its set's members (`O(|set|)` distances); a post-filtered read reads the
payload of every live row (`O(n)` payload reads, the inherent cost of a filter
no index answers) and scores only the rows the filter passes. A filter passing
nothing on a post-filtered read is the worst case: when the asks find no match,
the read scans every live row's payload before it answers `[]` — the price of
an exact empty answer. On a restricted read the same empty answer costs the
set alone. The remedy for a selective filter on a large collection is a
secondary index on the filtered field (`CREATE INDEX`): the filter is then
answered as a bitmap, and the read is a restricted one.

**Evidence.**

- `crates/velesdb-core/tests/filtered_near_recall.rs`: 3 000 points; the
  reviewers' probe shapes (filters passing 6 and 3 rows) and a sweep of
  filters passing one row in 2, 10, 50, 100 and 1 000, at `LIMIT` 1, 7 and
  40, under each `WITH` option the test lists, with and without an index on
  the filtered field. Each answer holds `min(LIMIT, matches)` rows, each a
  match, and the probe shapes' answers are the brute-force nearest.
- `crates/velesdb-core/src/collection/search/live_plan_tests.rs`: a counting
  seam on the exact scan proves the rows it scores are exactly the matches —
  a set's members on a restricted read, the rows the filter passes on a
  filtered one; the asks a rare filter makes stay within `MAX_ASKS` and
  under the scan's cost; the second ask is the depth the first answer's
  measured pass rate predicts.
- `crates/velesdb-core/src/collection/search/live_tests.rs` pins
  `Judged::needed`, `Judged::scan_cost` and `Nearest::next_ask` on fixed
  inputs.

No latency was measured for this change.
