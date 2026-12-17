# A filtered NEAR returns every match its LIMIT allows

Status: accepted

A `NEAR … AND <filter> LIMIT k` read returns `min(k, matches)` rows, whatever
the filter's selectivity and whatever `WITH` option it carries. The
oversampling estimate (`compute_oversampled_k`) sizes the first ask of the
index only. While fewer than `k` candidates are accepted and the index has more
to give, the read asks again for the larger of twice as many and what the
measured acceptance rate says `k` needs (`Judged::needed`). Past `MAX_ASK`, or
once an ask would reach every vector the read can reach, it scores every live
row exactly (`exact_nearest_live`). A walk restricted to the filter's
bitmap that answers short no longer settles the read either: restricted to
6 members among 3 000 points it reached 3, so it asks again and scans
exactly like any other short read.

**Why.** The read used to settle once it had judged as many live candidates as
the estimate asked for. Without statistics the estimate takes a filter to pass
half the rows, so a filter passing 6 of 3 000 points returned 2 of 5, or none,
and asking for a higher quality (`mode = 'accurate'`, a larger `ef_search`)
could return fewer rows than the default. Asking for higher quality must never
return fewer rows.

**Prior art.** The design follows the switch the literature measures between
post-filtering an approximate search and scanning the passing rows exactly:

- ACORN (Patel, Kraft, Guestrin, Zaharia, SIGMOD 2024,
  [arXiv:2403.04871](https://arxiv.org/abs/2403.04871)): pre-filtering is a
  brute-force scan of the passing rows, exact and cheap when few pass;
  post-filtering loses recall as selectivity drops.
- The filtered-ANN survey [arXiv:2505.06501](https://arxiv.org/abs/2505.06501)
  and the experimental study
  [arXiv:2508.16263](https://arxiv.org/abs/2508.16263): post-filtering is
  efficient when many rows pass and must expand its search, or fall back,
  when few do.
- The system study [arXiv:2602.11443](https://arxiv.org/abs/2602.11443)
  attributes stable recall to a hybrid of approximate and exact execution, and
  recall loss to a planner choosing an approximate scan on an estimate.

So the selectivity is measured, not assumed: the bitmap paths know it exactly
(`bitmap.len()`, and a selective bitmap is scanned exactly); the post-filter
path measures it on each answer and sizes the next ask from it, which sends a
selective filter to the exact scan in one or two asks.

**Cost.** A filter passing nothing scans exactly before it answers `[]`; that
is the price of an exact empty answer, bounded by the collection's size.

**Evidence.** `crates/velesdb-core/tests/filtered_near_recall.rs`: 3 000
points, filters passing 6 and 3 rows and every divisor selectivity from 1/2 to
1/1 000, `LIMIT` 1 to 40, each `WITH` option, indexed and not — each answer
holds `min(LIMIT, matches)` rows, and the selective ones are the brute-force
nearest.
