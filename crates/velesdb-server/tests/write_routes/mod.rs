//! Every route of the server that is no `GET`: the ones that write, each with
//! what it asks the observer and a request it accepts, and the ones that do
//! not ask through the write gate, each with why. Shared by the `write_gate*`
//! suites.
#![allow(dead_code)]

mod app;

use serde_json::{json, Value};

pub use app::App;

/// What a write route is sent.
pub enum Sent {
    Nothing,
    Json(Value),
    Raw(&'static str, Vec<u8>),
}

/// A write route: the request it takes, on a collection of the kind it
/// serves, and the questions it asks. A question is the hook, then what it
/// was asked: `dml UPSERT`, `ddl DROP`, `read Select`.
pub struct Write {
    pub method: &'static str,
    /// The path, as `routes.rs` declares it.
    pub route: &'static str,
    /// The collection of [`App`] it writes to.
    pub on: &'static str,
    pub asks: &'static [&'static str],
    /// The `VelesQL` statement that asks the same.
    pub statement: &'static str,
}

const DOCS: &str = "docs";
const LINKS: &str = "links";

const fn write(
    method: &'static str,
    route: &'static str,
    on: &'static str,
    asks: &'static [&'static str],
    statement: &'static str,
) -> Write {
    Write {
        method,
        route,
        on,
        asks,
        statement,
    }
}

const UPSERTS: &[&str] = &["dml UPSERT"];
const DELETES: &[&str] = &["dml DELETE", "read Select"];
const INSERTS_EDGE: &[&str] = &["dml INSERT_EDGE"];
const DELETES_EDGE: &[&str] = &["dml DELETE_EDGE", "read GraphTraversal"];
const ALTERS: &[&str] = &["ddl ALTER"];
/// The read decides what the answer tells, and refuses nothing.
const REBUILDS: &[&str] = &["ddl ALTER", "read Select"];

const UPSERT: &str = "UPSERT INTO docs (id, vector, n) VALUES (1, $v, 1)";
const DELETE: &str = "DELETE FROM docs WHERE id = 1";
const INSERT_EDGE: &str = "INSERT EDGE INTO links (id = 8, source = 2, target = 1, label = 'L')";
const DELETE_EDGE: &str = "DELETE EDGE 7 FROM links";
const ALTER: &str = "ALTER COLLECTION docs SET (auto_reindex = true)";
const TRAIN: &str = "TRAIN QUANTIZER ON docs WITH (m = 1, k = 2)";

/// Every route that writes to a collection, creates one or drops one.
pub const WRITES: &[Write] = &[
    write(
        "POST",
        "/collections",
        DOCS,
        &["ddl CREATE"],
        "CREATE COLLECTION docs (dimension = 2, metric = 'cosine')",
    ),
    write(
        "DELETE",
        "/collections/{name}",
        DOCS,
        &["ddl DROP"],
        "DROP COLLECTION docs",
    ),
    write("POST", "/collections/{name}/points", DOCS, UPSERTS, UPSERT),
    write(
        "POST",
        "/collections/{name}/points/raw",
        DOCS,
        UPSERTS,
        UPSERT,
    ),
    write(
        "POST",
        "/collections/{name}/points/stream",
        DOCS,
        UPSERTS,
        UPSERT,
    ),
    write(
        "POST",
        "/collections/{name}/stream/insert",
        DOCS,
        UPSERTS,
        UPSERT,
    ),
    write(
        "DELETE",
        "/collections/{name}/points/{id}",
        DOCS,
        DELETES,
        DELETE,
    ),
    write(
        "POST",
        "/collections/{name}/points/delete",
        DOCS,
        DELETES,
        DELETE,
    ),
    write(
        "PATCH",
        "/collections/{name}/points/{id}/ttl",
        DOCS,
        &["dml UPDATE", "read Select"],
        "UPDATE docs SET n = 2 WHERE id = 1",
    ),
    write(
        "POST",
        "/collections/{name}/relations",
        LINKS,
        INSERTS_EDGE,
        INSERT_EDGE,
    ),
    write(
        "POST",
        "/collections/{name}/graph/edges",
        LINKS,
        INSERTS_EDGE,
        INSERT_EDGE,
    ),
    write(
        "POST",
        "/collections/{name}/graph/edges/batch",
        LINKS,
        INSERTS_EDGE,
        INSERT_EDGE,
    ),
    write(
        "DELETE",
        "/collections/{name}/relations/{edge_id}",
        LINKS,
        DELETES_EDGE,
        DELETE_EDGE,
    ),
    write(
        "DELETE",
        "/collections/{name}/graph/edges/{edge_id}",
        LINKS,
        DELETES_EDGE,
        DELETE_EDGE,
    ),
    write(
        "PUT",
        "/collections/{name}/graph/nodes/{node_id}/payload",
        LINKS,
        &["dml INSERT_NODE"],
        "INSERT NODE INTO links (id = 1, n = 2)",
    ),
    write(
        "POST",
        "/collections/{name}/indexes",
        DOCS,
        &["ddl CREATE_INDEX"],
        "CREATE INDEX ON docs (n)",
    ),
    write(
        "DELETE",
        "/collections/{name}/indexes/{label}/{property}",
        DOCS,
        &["ddl DROP_INDEX"],
        "DROP INDEX ON docs (n)",
    ),
    write(
        "POST",
        "/collections/{name}/analyze",
        DOCS,
        &["ddl ANALYZE", "read Select"],
        "ANALYZE docs",
    ),
    write(
        "POST",
        "/collections/{name}/index/rebuild",
        DOCS,
        REBUILDS,
        TRAIN,
    ),
    write("POST", "/collections/{name}/vacuum", DOCS, REBUILDS, TRAIN),
    write("POST", "/collections/{name}/compact", DOCS, ALTERS, ALTER),
    write(
        "POST",
        "/collections/{name}/locality/reorder",
        DOCS,
        ALTERS,
        ALTER,
    ),
    write(
        "POST",
        "/collections/{name}/stream/enable",
        DOCS,
        ALTERS,
        ALTER,
    ),
];

/// The other routes that are no `GET`.
pub const NO_WRITES: &[(&str, &str)] = &[
    // Reads: the read gate decides them.
    ("POST", "/collections/{name}/points/scroll"),
    ("POST", "/collections/{name}/search"),
    ("POST", "/collections/{name}/search/batch"),
    ("POST", "/collections/{name}/search/multi"),
    ("POST", "/collections/{name}/search/multi/ids"),
    ("POST", "/collections/{name}/search/text"),
    ("POST", "/collections/{name}/search/hybrid"),
    ("POST", "/collections/{name}/search/ids"),
    ("POST", "/collections/{name}/match"),
    ("POST", "/collections/{name}/graph/traverse"),
    ("POST", "/collections/{name}/graph/traverse/parallel"),
    ("POST", "/collections/{name}/graph/search"),
    // Statements: core asks what each needs.
    ("POST", "/query"),
    ("POST", "/aggregate"),
    ("POST", "/query/explain"),
    // Nothing to ask: `FLUSH` asks nothing either, and the guard-rails are
    // no collection's.
    ("POST", "/collections/{name}/flush"),
    ("PUT", "/guardrails"),
];

impl Write {
    pub fn name(&self) -> String {
        format!("{} {}", self.method, self.route)
    }

    /// Whether it is refused to a caller who may not read.
    pub fn needs_read(&self) -> bool {
        self.asks.len() > 1 && self.asks != REBUILDS
    }

    /// The questions it asks of `collection`, in order.
    pub fn questions(&self, collection: &str) -> Vec<String> {
        let asked = |question: &&str| format!("{question} {collection}");
        self.asks.iter().map(asked).collect()
    }

    pub fn uri(&self, collection: &str) -> String {
        self.route
            .replace("{name}", collection)
            .replace("{edge_id}", "7")
            .replace("{node_id}", "1")
            .replace("{id}", "1")
            .replace("{label}", "L")
            .replace("{property}", "p")
    }

    /// A body the route accepts.
    pub fn body(&self, collection: &str) -> Sent {
        let point = json!({"id": 3, "vector": [1.0, 0.0], "payload": {"n": 3}});
        let edge = json!({"id": 8, "source": 2, "target": 1, "label": "L"});
        let rest = self.route.trim_start_matches("/collections");
        Sent::Json(match (self.method, rest.trim_start_matches("/{name}/")) {
            ("POST", "") => json!({"name": collection, "dimension": 2, "metric": "cosine"}),
            ("POST", "points") => json!({ "points": [point] }),
            ("POST", "points/raw") => {
                let batch = velesdb_core::wire::vrb1::encode(&[3], &[1.0, 0.0], 2);
                return Sent::Raw("application/octet-stream", batch);
            }
            ("POST", "points/stream") => {
                let line = format!("{point}\n").into_bytes();
                return Sent::Raw("application/x-ndjson", line);
            }
            ("POST", "stream/insert") => point,
            ("POST", "points/delete") => json!({"ids": [1]}),
            ("PATCH", _) => json!({"ttl_seconds": 60}),
            ("POST", "relations") => json!({"source": 2, "target": 1, "rel_type": "L"}),
            ("POST", "graph/edges") => edge,
            ("POST", "graph/edges/batch") => json!({ "edges": [edge] }),
            ("PUT", _) => json!({"payload": {"n": 2}}),
            ("POST", "indexes") => json!({"label": "M", "property": "q", "index_type": "hash"}),
            ("POST", "stream/enable") => json!({}),
            _ => return Sent::Nothing,
        })
    }

    /// A body that reads but that the route refuses on a collection it finds,
    /// when it has one.
    pub fn misshapen(&self, collection: &str) -> Option<Sent> {
        let edge = json!({"id": 8, "source": 2, "target": 1, "label": "L", "properties": "x"});
        let rest = self.route.trim_start_matches("/collections");
        Some(Sent::Json(
            match (self.method, rest.trim_start_matches("/{name}/")) {
                ("POST", "") => json!({"name": collection, "dimension": 2, "metric": "nope"}),
                ("POST", "points") => {
                    let point = json!({"id": 1, "vector": []});
                    json!({ "points": vec![point; 100_001] })
                }
                ("POST", "points/raw") => {
                    return Some(Sent::Raw("application/octet-stream", b"nope".to_vec()))
                }
                ("POST", "stream/insert") => json!({"id": 1, "vector": [1.0]}),
                ("POST", "points/delete") => json!({ "ids": vec![1; 10_001] }),
                ("POST", "relations") => {
                    json!({"source": 2, "target": 1, "rel_type": "L", "properties": "x"})
                }
                ("POST", "graph/edges") => edge,
                ("POST", "graph/edges/batch") => json!({ "edges": [edge] }),
                ("POST", "indexes") => json!({"label": "M", "property": "q", "index_type": "nope"}),
                ("POST", "stream/enable") => json!({"buffer_size": 0}),
                _ => return None,
            },
        ))
    }
}
