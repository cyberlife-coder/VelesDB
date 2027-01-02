//! Whitelisted tools the agent may call — every one resolves to a real
//! `VelesQL`/Database operation, and only these names dispatch.

use velesdb_core::{collection::graph::TraversalConfig, Database};

use crate::collection_helpers::{
    find_collection, note_of_those_not_open, why_not_given, TypedCollection,
};

/// The whitelist, in help order. Anything outside it is refused.
pub const TOOL_NAMES: &[&str] = &[
    "list",
    "describe",
    "search",
    "hybrid",
    "explain",
    "aggregate",
    "graph",
];

/// One-line contract per tool, embedded in the LLM prompt and offline help.
pub const TOOL_DOCS: &str = "\
list()                                  -> all collection names
describe(<collection>)                  -> stats + row count
search(<collection> <field> <term>)     -> SELECT … WHERE field MATCH 'term'
hybrid(<collection> <field> <term>)     -> same query flagged hybrid;
                                          the offline agent has no embedder so
                                          it runs the MATCH branch and says so
explain(<collection> <field> <term>)    -> EXPLAIN of that same query
aggregate(<collection> <field>)         -> SELECT field, COUNT(*) GROUP BY
graph(<graph> <node_id>)                -> BFS traversal from the node";

/// Dispatch `tool(args)`. Returns the observation text; refusals are `Err`.
pub fn call(db: &Database, tool: &str, args: &str) -> Result<String, String> {
    let a: Vec<&str> = args.split_whitespace().collect();
    match tool {
        "list" => list(db),
        "describe" => describe(db, a.first().copied().unwrap_or("")),
        "search" => query_tool(db, &a, false),
        "hybrid" => query_tool(db, &a, true),
        "explain" => explain(db, &a),
        "aggregate" => aggregate(db, &a),
        "graph" => graph(db, &a),
        _ => Err(format!(
            "unknown tool '{tool}' (whitelist: {})",
            TOOL_NAMES.join(", ")
        )),
    }
}

fn list(db: &Database) -> Result<String, String> {
    let names = db.collection_names().map_err(|error| error.to_string())?;
    let open = if names.open.is_empty() {
        "no collections".to_string()
    } else {
        format!(
            "{} collection(s): {}",
            names.open.len(),
            names.open.join(", ")
        )
    };
    Ok(match note_of_those_not_open(&names) {
        Some(note) => format!("{open}. {note}"),
        None => open,
    })
}

fn describe(db: &Database, name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Err("describe needs a collection name".to_string());
    }
    let found = find_collection(db, name).map_err(|e| why_not_given(&e, "collection"))?;
    let kind = match found {
        TypedCollection::Graph(_) => "graph",
        TypedCollection::Vector(_) | TypedCollection::Metadata(_) => "vector/metadata",
    };
    match db.get_collection_stats(name) {
        Ok(Some(s)) => Ok(format!("{name}: kind={kind} stats={s:?}")),
        Ok(None) => Ok(format!("{name}: kind={kind} (no stats file yet)")),
        Err(e) => Err(format!("describe {name}: {e}")),
    }
}

/// Arguments come from the LLM and are interpolated into a statement —
/// only plain identifiers are allowed through. `;`, quotes, `*`, `,`,
/// spaces and comments are refused before they can carry VelesQL syntax.
fn ident<'a>(what: &str, s: &'a str) -> Result<&'a str, String> {
    let mut chars = s.chars();
    let ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(s)
    } else {
        Err(format!(
            "invalid {what} '{s}': expected [A-Za-z_][A-Za-z0-9_]*"
        ))
    }
}

/// `SELECT * WHERE <field> MATCH '<term>'` shared by search/hybrid/explain —
/// one builder so the identifier check cannot drift between callers.
fn select_match(tool: &str, a: &[&str]) -> Result<String, String> {
    if a.len() < 3 {
        return Err(format!("{tool} needs <collection> <field> <term>"));
    }
    let coll = ident("collection", a[0])?;
    let field = ident("field", a[1])?;
    let term = a[2..].join(" ").replace('\'', "''");
    Ok(format!(
        "SELECT * FROM {coll} WHERE {field} MATCH '{term}' LIMIT 5"
    ))
}

/// Text search. `hybrid` is documented honestly: without an embedder the
/// agent can only run the MATCH branch, and the observation says so.
fn query_tool(db: &Database, a: &[&str], hybrid: bool) -> Result<String, String> {
    let sql = select_match(if hybrid { "hybrid" } else { "search" }, a)?;
    let note = if hybrid {
        "hybrid requested; no embedder — MATCH branch only. "
    } else {
        ""
    };
    run_sql(db, &sql).map(|r| format!("{note}{r}"))
}

fn explain(db: &Database, a: &[&str]) -> Result<String, String> {
    let sql = select_match("explain", a)?;
    let parsed = velesdb_core::velesql::Parser::parse(&sql).map_err(|e| format!("parse: {e}"))?;
    let plan = db
        .explain_query(&parsed)
        .map_err(|e| format!("explain: {e}"))?;
    Ok(format!("{sql}\n{}", plan.to_tree()))
}

fn aggregate(db: &Database, a: &[&str]) -> Result<String, String> {
    if a.len() < 2 {
        return Err("aggregate needs <collection> <field>".to_string());
    }
    let coll = ident("collection", a[0])?;
    let field = ident("field", a[1])?;
    let sql = format!("SELECT {field}, COUNT(*) FROM {coll} GROUP BY {field}");
    run_sql(db, &sql)
}

fn graph(db: &Database, a: &[&str]) -> Result<String, String> {
    let (name, node) = match (a.first(), a.get(1)) {
        (Some(n), Some(id)) => (*n, *id),
        _ => return Err("graph needs <graph> <node_id>".to_string()),
    };
    let node: u64 = node
        .parse()
        .map_err(|_| format!("graph node '{node}' is not a u64"))?;
    let col = db
        .find_graph_collection(name)
        .map_err(|error| why_not_given(&error, "graph"))?;
    let cfg = TraversalConfig {
        min_depth: 1,
        max_depth: 2,
        limit: 50,
        ..TraversalConfig::default()
    };
    let hits = col
        .traverse_bfs(node, &cfg)
        .map_err(|error| format!("graph traversal failed: {error}"))?;
    let desc: Vec<String> = hits
        .iter()
        .map(|r| format!("{}(d{})", r.target_id, r.depth))
        .collect();
    Ok(format!(
        "{name} BFS depth<=2 from {node}: {} node(s): {}",
        hits.len(),
        desc.join(", ")
    ))
}

/// Run a VelesQL statement and flatten rows for the transcript.
fn run_sql(db: &Database, sql: &str) -> Result<String, String> {
    let res = crate::repl_execute::execute_query(db, sql, None, None)
        .map_err(|e| format!("query failed: {e:#}"))?;
    if res.rows.is_empty() {
        return Ok(format!("{sql} -> 0 rows"));
    }
    let mut out = format!("{sql} -> {} row(s):", res.rows.len());
    for row in res.rows.iter().take(10) {
        out.push_str(&format!(
            "\n  {}",
            serde_json::to_string(row).unwrap_or_default()
        ));
    }
    if res.rows.len() > 10 {
        out.push_str(&format!("\n  … {} more", res.rows.len() - 10));
    }
    Ok(out)
}
