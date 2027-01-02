//! The answers every operation that takes a body can give before it reads it.

use utoipa::openapi::path::Operation;
use utoipa::openapi::{Content, ObjectBuilder, OpenApi, RefOr, Response, ResponseBuilder};

const JSON: &str = "application/json";

/// Documents, on each operation with a body, the refusals of one that cannot
/// be read, but those the operation documents itself.
pub(crate) struct BodyRefusalsAddon;

impl utoipa::Modify for BodyRefusalsAddon {
    fn modify(&self, openapi: &mut OpenApi) {
        let items = openapi.paths.paths.values_mut();
        let operations = items.flat_map(|item| {
            [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.patch,
            ]
        });
        operations.flatten().for_each(document);
    }
}

fn document(operation: &mut Operation) {
    let Some(RefOr::T(body)) = &operation.request_body else {
        return;
    };
    let mut refusals = vec![("413", "The body is larger than the server takes")];
    if body.content.contains_key(JSON) {
        refusals.push(("400", "The body is not JSON"));
        refusals.push(("415", "Content-Type is not application/json"));
    }
    let responses = &mut operation.responses.responses;
    for (status, why) in refusals {
        let documented = responses.entry(status.to_string());
        documented.or_insert_with(|| plain_text(why).into());
    }
}

fn plain_text(why: &str) -> Response {
    let text = ObjectBuilder::new().schema_type(utoipa::openapi::Type::String);
    let content = Content::new(Some(RefOr::T(text.build().into())));
    ResponseBuilder::new()
        .description(why)
        .content("text/plain", content)
        .build()
}
