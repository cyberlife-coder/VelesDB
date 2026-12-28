//! How the fields of a [`ScrollRequest`](super::ScrollRequest) are read from a
//! body and described in the `OpenAPI` document.

use serde::Deserialize;

/// `OpenAPI` schema for the scroll `cursor` input: an integer-or-string ID
/// (precision-safe) that keeps the cursor-specific "resume after" semantics
/// rather than the generic point-ID description.
#[cfg(feature = "openapi")]
pub(super) fn cursor_schema() -> utoipa::openapi::schema::OneOfBuilder {
    use utoipa::openapi::schema::{ObjectBuilder, Type};
    // `cursor` is `Option<u64>`: the deserializer accepts an integer, a
    // precision-safe string, or `null` (= start from the beginning). The
    // `null` branch keeps the spec in step with that leniency.
    super::serde_id::id_oneof()
        .item(ObjectBuilder::new().schema_type(Type::Null))
        .description(Some(
            "Resume after this point ID (exclusive). Omit or send null to \
             start from the beginning. Accepts a JSON integer or a \
             precision-safe string.",
        ))
}

/// `OpenAPI` schema for the scroll `batch_size` input: what a request body may
/// hold, without how
/// [`ScrollRequest::batch_size`](super::ScrollRequest::batch_size) stores an
/// omitted one.
#[cfg(feature = "openapi")]
pub(super) fn batch_size_schema() -> utoipa::openapi::schema::ObjectBuilder {
    use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, SchemaType, Type};
    ObjectBuilder::new()
        .schema_type(SchemaType::from_iter([Type::Integer, Type::Null]))
        .format(Some(SchemaFormat::KnownFormat(KnownFormat::Int32)))
        .minimum(Some(0))
        .description(Some(
            "Points per batch: at least 1, at most the database's\n\
             `search.max_results` (core refuses a larger page). Omitted: 100, or\n\
             `search.max_results` when that is lower.",
        ))
}

/// What `batch_size` holds when the body names none.
pub(super) const fn omitted_batch_size() -> u32 {
    u32::MAX
}

/// A `batch_size` as written, one below [`omitted_batch_size`] at most: far
/// above every ceiling, so it stays a request core refuses. `null` is omitted.
pub(super) fn deserialize_batch_size<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let written = Option::<u32>::deserialize(deserializer)?;
    Ok(written.map_or_else(omitted_batch_size, |size| size.min(u32::MAX - 1)))
}
