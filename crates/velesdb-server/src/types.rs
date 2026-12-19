//! Request/Response types for VelesDB REST API.
//!
//! Canonical DTOs are defined in `velesdb_core::api_types` and re-exported here.
//! Server-specific types that are not shared with other crates remain in this file.

// Re-export all canonical DTOs from core's api_types module.
// The `openapi` feature is enabled in this crate, providing ToSchema derives.
pub use velesdb_core::api_types::*;

/// `/points/scroll`'s request. Kept server-side, in place of core's
/// `ScrollRequest` (whose `batch_size` defaults to 100), so that an omitted
/// `batch_size` stays omitted: a default is not a request, and core pages
/// within the ceiling when none is given
/// (`SearchConfig::scroll_batch_size`). The wire body is unchanged.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct ScrollRequest {
    /// Resume after this point ID (exclusive). Omit to start from beginning.
    #[serde(
        default,
        deserialize_with = "velesdb_core::api_types::serde_id::deserialize_option_id_from_string_or_number"
    )]
    #[schema(schema_with = velesdb_core::api_types::scroll_cursor_schema)]
    pub cursor: Option<u64>,
    /// Points per batch: at least 1, at most the database's
    /// `search.max_results` (core refuses a larger page). Omitted: 100, or
    /// `search.max_results` when that is lower.
    #[serde(default)]
    pub batch_size: Option<u32>,
    /// Optional filter expression.
    #[serde(default)]
    pub filter: Option<serde_json::Value>,
}

/// `/search/multi`'s request: core's `MultiQuerySearchRequest`
/// plus the `branch_weights` `weighted_rrf` and `relative_score` read.
///
/// Kept server-side on purpose: the core DTO is a published,
/// externally-constructible struct, so a new pub field would break
/// downstream struct literals — the semver gate refuses it
/// (`constructible_struct_adds_field`). `#[serde(flatten)]` keeps the wire
/// body byte-identical.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct MultiQuerySearchRequestWithWeights {
    /// Every field core's DTO declares.
    #[serde(flatten)]
    pub base: velesdb_core::api_types::MultiQuerySearchRequest,
    /// One weight per query vector, in vector order: `weighted_rrf`'s, the
    /// parameter it cannot default, and `relative_score` / `rsf`'s, which
    /// then replace its `dense_weight` / `sparse_weight`. Ignored by every
    /// other strategy, like the scalar weight fields.
    #[serde(default)]
    pub branch_weights: Option<Vec<f32>>,
}

/// `/search/hybrid`'s request: core's `HybridSearchRequest` plus `rrf_k`.
///
/// Kept server-side for the same reason as `MultiQuerySearchRequestWithWeights`:
/// the core DTO is published and externally constructible, so a new pub
/// field is a major bump — `#[serde(flatten)]` keeps the wire body identical.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct HybridSearchRequestWithRrf {
    /// Every field core's DTO declares.
    #[serde(flatten)]
    pub base: velesdb_core::api_types::HybridSearchRequest,
    /// Optional reciprocal-rank-fusion constant (engine default when omitted).
    /// Lower values amplify rank differences between the vector and text
    /// branches.
    #[serde(default)]
    #[schema(example = 60)]
    pub rrf_k: Option<u32>,
}

/// The plain-text `422` axum answers for a request body it cannot deserialise.
///
/// The `Json<T>` extractor rejects a malformed body **before the handler
/// runs**, so the payload is a bare string, not an [`ErrorResponse`] — a
/// client that parses every error as JSON fails twice, once on the request
/// and once on the error.
///
/// Declared once and referenced by every operation that takes a JSON body.
/// #2276 wrote it inline on three of them and #2291 measured the other
/// twenty-one; one `components/responses` entry is what keeps a generated
/// client with a single type for it instead of twenty-four inline copies.
#[derive(utoipa::ToResponse)]
#[response(
    description = "A body the server cannot deserialise: a field of the wrong type, or JSON that does not match the request schema.",
    content_type = "text/plain"
)]
pub struct MalformedBody(#[allow(dead_code)] String);
