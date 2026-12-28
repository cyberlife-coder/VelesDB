//! The answer every operation on one collection can give: another process has
//! the collection open.

use utoipa::openapi::{Content, OpenApi, Ref, Response, ResponseBuilder};

const ONE_COLLECTION: &str = "/collections/{name}";
const IN_USE: &str = "another process has the collection open (VELES-041): try again later";

/// Documents the `503` of a collection in use on the operations of the paths of
/// one collection, beside what an operation says of its own `503`.
pub(crate) struct InUseAddon;

impl utoipa::Modify for InUseAddon {
    fn modify(&self, openapi: &mut OpenApi) {
        let paths = openapi.paths.paths.iter_mut();
        let of_one = paths.filter(|(path, _)| path.starts_with(ONE_COLLECTION));
        for (_, item) in of_one {
            let operations = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.patch,
            ];
            for operation in operations.into_iter().flatten() {
                let own = operation.responses.responses.remove("503");
                let documented = in_use_beside(own.as_ref().and_then(described));
                let responses = &mut operation.responses.responses;
                responses.insert("503".to_string(), documented.into());
            }
        }
    }
}

fn described(own: &utoipa::openapi::RefOr<Response>) -> Option<&str> {
    match own {
        utoipa::openapi::RefOr::T(response) => Some(&response.description),
        utoipa::openapi::RefOr::Ref(_) => None,
    }
}

fn in_use_beside(own: Option<&str>) -> Response {
    let mut in_use = IN_USE.to_string();
    let description = if let Some(own) = own {
        format!("{own}; or {in_use}")
    } else {
        in_use.replace_range(..1, "A");
        in_use
    };
    let error = Ref::from_schema_name("ErrorResponse");
    ResponseBuilder::new()
        .description(description)
        .content("application/json", Content::new(Some(error)))
        .build()
}
