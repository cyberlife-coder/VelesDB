//! Request/Response types for VelesDB REST API.
//!
//! Canonical DTOs are defined in `velesdb_core::api_types` and re-exported here.
//! Server-specific types that are not shared with other crates remain in this file.

// Re-export all canonical DTOs from core's api_types module.
// The `openapi` feature is enabled in this crate, providing ToSchema derives.
pub use velesdb_core::api_types::*;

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

/// The `409` every graph operation answers for a collection that exists
/// under the name but is not a graph collection, and a write of one for a
/// collection deleted meanwhile.
///
/// Declared once in `components/responses` and referenced by each graph
/// operation, so the body stays the one `ErrorResponse` schema instead of an
/// inline copy per operation. A unit type with a hand-written
/// [`utoipa::ToResponse`]: the derive needs a field to read the body type
/// from, and that field would exist only to be never read.
pub struct NotAGraphCollection;

/// The `409` of the two operations that add edges: the collection is not a
/// graph collection, an edge of that id is already stored, or the collection
/// was deleted meanwhile.
pub struct GraphEdgeConflict;

/// The `403` of every operation that writes: the observer's policy refuses it.
/// The same for a collection that exists and for one that does not.
pub struct WriteRefused;

/// A `components/responses` entry whose body is the `ErrorResponse` schema,
/// by reference.
fn error_response_component(
    description: &str,
) -> utoipa::openapi::RefOr<utoipa::openapi::Response> {
    utoipa::openapi::ResponseBuilder::new()
        .description(description)
        .content(
            "application/json",
            utoipa::openapi::Content::new(Some(utoipa::openapi::Ref::from_schema_name(
                "ErrorResponse",
            ))),
        )
        .build()
        .into()
}

impl<'r> utoipa::ToResponse<'r> for NotAGraphCollection {
    fn response() -> (&'r str, utoipa::openapi::RefOr<utoipa::openapi::Response>) {
        (
            "NotAGraphCollection",
            error_response_component(
                "A collection of this name exists but is not a graph collection: graph \
                 operations run on a collection created with `collection_type = \"graph\"`. Or, \
                 for a write, it was deleted since it was looked up (VELES-040).",
            ),
        )
    }
}

impl<'r> utoipa::ToResponse<'r> for WriteRefused {
    fn response() -> (&'r str, utoipa::openapi::RefOr<utoipa::openapi::Response>) {
        (
            "WriteRefused",
            error_response_component(
                "The access policy refuses the write (VELES-037), whether or not the \
                 collection exists; nothing is written.",
            ),
        )
    }
}

impl<'r> utoipa::ToResponse<'r> for GraphEdgeConflict {
    fn response() -> (&'r str, utoipa::openapi::RefOr<utoipa::openapi::Response>) {
        (
            "GraphEdgeConflict",
            error_response_component(
                "A collection of this name exists but is not a graph collection, an edge of \
                 this id is already stored (VELES-019 EdgeExists), or the collection was \
                 deleted since it was looked up (VELES-040).",
            ),
        )
    }
}
