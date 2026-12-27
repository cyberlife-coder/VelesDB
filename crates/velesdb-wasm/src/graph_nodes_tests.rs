//! Test support: a graph's nodes. An edge joins two stored nodes — `INSERT
//! EDGE` refuses another endpoint (`VELES-022`), as core does — so a test
//! that writes edges into a graph-only collection writes their nodes first.

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;

/// A database whose `collection` graph holds the nodes `ids`.
pub(crate) fn with_nodes(collection: &str, ids: impl IntoIterator<Item = u64>) -> DatabaseInner {
    let mut db = DatabaseInner::new();
    seed_nodes(&mut db, collection, ids);
    db
}

/// Writes the nodes `ids`, each with no payload, into `collection`'s graph.
pub(crate) fn seed_nodes(
    db: &mut DatabaseInner,
    collection: &str,
    ids: impl IntoIterator<Item = u64>,
) {
    for id in ids {
        let sql = format!("INSERT NODE INTO {collection} (id = {id}, payload = '{{}}')");
        execute(db, &sql, None).expect("test: insert node");
    }
}

/// Writes the edge `source -[label]-> target` into `collection`'s graph,
/// with its two nodes.
pub(crate) fn seed_edge(db: &mut DatabaseInner, collection: &str, ends: (u64, u64), label: &str) {
    let (source, target) = ends;
    seed_nodes(db, collection, [source, target]);
    let sql = format!(
        "INSERT EDGE INTO {collection} (source = {source}, target = {target}, label = '{label}')"
    );
    execute(db, &sql, None).expect("test: insert edge");
}
