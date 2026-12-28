//! The plan-cache key of a statement (CACHE-02): its canonical text and the
//! generations of the collections it reads.

use super::Database;
use crate::velesql::Query;

/// `query` without the names its `FROM`s go by (`SelectStatement::from_alias`),
/// which no plan reads: a collection handle scopes a statement onto its
/// collection and keeps the name its `FROM` was written with as such a name
/// ([`crate::velesql::scope_to_collection`]) — on the statement and on each
/// set-operation operand — and the read is the database's read of that
/// collection all the same, and so is its plan. (The read an `EXPLAIN`
/// carries is keyed as that read, never as the `EXPLAIN`.) Cleared on the AST, field by field, so a value the statement
/// carries under a map key of the same name (a fusion parameter) stays in
/// the key. A column the statement qualifies with a name stays in its text.
/// Borrowed when no `FROM` goes by a name.
fn without_from_aliases(query: &Query) -> std::borrow::Cow<'_, Query> {
    let operands = query.compound.iter().flat_map(|c| &c.operations);
    let named = std::iter::once(&query.select)
        .chain(operands.map(|(_, operand)| operand))
        .any(|select| !select.from_alias.is_empty());
    if !named {
        return std::borrow::Cow::Borrowed(query);
    }
    let mut keyed = query.clone();
    keyed.select.from_alias.clear();
    for (_, operand) in keyed.compound.iter_mut().flat_map(|c| &mut c.operations) {
        operand.from_alias.clear();
    }
    std::borrow::Cow::Owned(keyed)
}

impl Database {
    /// Produces a canonical JSON string for a `serde_json::Value`.
    ///
    /// Recursively sorts the keys of every JSON object so that two values
    /// representing the same logical structure always produce identical bytes,
    /// regardless of the `HashMap` iteration order used during serialization.
    ///
    /// This is required because `FusionConfig::params` and
    /// `TrainStatement::params` are `HashMap`-backed; `serde_json` serialises
    /// them in hash-order, which is non-deterministic across invocations.
    /// Every key stays: what no plan reads is cleared on the AST before it
    /// is serialised ([`without_from_aliases`]), never by a key's name.
    fn canonical_json(value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                // Without the `preserve_order` feature flag, `serde_json::Map` is already
                // backed by `BTreeMap` and therefore already sorted. This explicit sort
                // step is kept as defense-in-depth: if `preserve_order` is ever enabled
                // in `Cargo.toml` (which switches the backing store to `IndexMap` and
                // preserves insertion order), the canonical key ordering is still upheld
                // without any change to this function.
                let sorted: serde_json::Map<String, serde_json::Value> = map
                    .into_iter()
                    .map(|(k, v)| (k, Self::canonical_json(v)))
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .collect();
                serde_json::Value::Object(sorted)
            }
            serde_json::Value::Array(arr) => {
                serde_json::Value::Array(arr.into_iter().map(Self::canonical_json).collect())
            }
            other => other,
        }
    }

    /// Builds a deterministic cache key for a query (CACHE-02).
    ///
    /// Serialises the query to canonical JSON (object keys sorted recursively),
    /// reads the current `schema_version`, and gathers per-collection
    /// `write_generation` and index generation counters (sorted by
    /// collection name) to form a `PlanKey`: a write, and a `CREATE INDEX`
    /// or `DROP INDEX` on any path, each move the key.
    ///
    /// The names the statement's `FROM`s go by (`SelectStatement::from_alias`)
    /// are no part of the key: no plan reads them, and a collection handle
    /// writes one when it scopes a statement onto its collection.
    ///
    /// The key of a statement as it is written: a top-level `MATCH` that
    /// names its collection through `_collection` is planned on that
    /// collection, which only `plan_key` reads from the parameters.
    ///
    /// # Why canonical JSON instead of `Debug`
    ///
    /// `format!("{query:?}")` is non-deterministic when the `Query` AST
    /// contains `HashMap`-backed fields (`FusionConfig::params`,
    /// `TrainStatement::params`) because `HashMap` iteration order is not
    /// guaranteed across invocations. Canonical JSON with sorted object keys
    /// is stable and produces the same byte sequence for logically identical
    /// queries.
    #[must_use]
    pub fn build_plan_key(&self, query: &Query) -> crate::cache::PlanKey {
        use std::hash::{BuildHasher, Hasher};

        // Serialise via serde_json, then canonicalise (sort object keys) before hashing.
        // Fallback to Debug representation if serialization fails (should never happen in
        // practice since all Query fields are Serialize, but erring on the side of liveness).
        let keyed = without_from_aliases(query);
        let query_text = serde_json::to_value(keyed.as_ref())
            .map(Self::canonical_json)
            .and_then(|v| serde_json::to_string(&v))
            .unwrap_or_else(|_| format!("{keyed:?}"));

        let mut hasher = rustc_hash::FxBuildHasher.build_hasher();
        hasher.write(query_text.as_bytes());
        let query_hash = hasher.finish();

        let schema_version = self.schema_version();
        let collection_names = Self::referenced_collection_names(query);

        // Build generations vector in sorted collection order: a collection's
        // data and its index set, each a counter that only grows, so their
        // sum moves whenever either does (`PlanKey::collection_generations`).
        let collection_generations: smallvec::SmallVec<[u64; 4]> = collection_names
            .iter()
            .map(|name| {
                self.collection_write_generation(name).unwrap_or(0)
                    + self.collection_index_generation(name).unwrap_or(0)
            })
            .collect();

        // Issue #608: parallel vector of analyze generations so that running
        // ANALYZE alone (no data mutation) still flips the cache key and
        // rebuilds plans with the fresh calibrated cost estimates.
        let analyze_generations: smallvec::SmallVec<[u64; 4]> = collection_names
            .iter()
            .map(|name| self.collection_analyze_generation(name).unwrap_or(0))
            .collect();

        crate::cache::PlanKey {
            // Issue #902: store the canonical text so PlanKey equality is
            // collision-safe. query_hash stays a Hash accelerator only.
            query_text: query_text.into(),
            query_hash,
            schema_version,
            collection_generations,
            analyze_generations,
        }
    }
}
