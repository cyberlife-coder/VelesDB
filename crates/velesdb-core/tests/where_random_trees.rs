//! Every path that reads a `WHERE` answers the rows it holds for: random
//! trees of `AND` / `OR` / `NOT` over metadata, graph, text and
//! `similarity()` leaves, `null` and absent fields included, run by a plain
//! `SELECT`, `COUNT(*)`, `GROUP BY`, `ORDER BY`, each ranked search and a
//! `JOIN`, with and without secondary indexes, against a naive three-valued
//! evaluation.

#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

/// Fewer rows than the smallest ranked over-fetch (ten times `LIMIT 1`), so
/// a missing row is never the documented window's.
const ROWS: u64 = 9;
const TREES: usize = 160;

/// A fixed-seed generator (splitmix64): the same trees on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }

    fn either(&mut self, one: &'static str, other: &'static str) -> &'static str {
        if self.below(2) == 0 {
            one
        } else {
            other
        }
    }
}

/// `k`: a value, `null`, or absent; `x`: distinct, so an order has no tie.
fn k_of(id: u64) -> Option<u64> {
    [Some(3), Some(1), None, Some(3), None, Some(2)][usize::try_from(id % 6).unwrap()]
}

fn x_of(id: u64) -> u64 {
    id * 5 % 11
}

fn words(id: u64) -> &'static str {
    ["red all", "blue all", "red blue all"][usize::try_from(id % 3).unwrap()]
}

/// The cosine with `$v` falls with the id, `similarity > 0.7` for ids 1 to 4.
fn vector(id: u64) -> Vec<f32> {
    let angle = f32::from(u16::try_from(id).unwrap()) * 0.17;
    vec![angle.cos(), angle.sin()]
}

fn edges(label: &str) -> &'static [(u64, u64)] {
    match label {
        "R" => &[(1, 2), (2, 3), (4, 1), (6, 7), (9, 9)],
        _ => &[(2, 1), (3, 5), (4, 6), (5, 5), (7, 8), (8, 1)],
    }
}

#[derive(Clone, Debug)]
enum Tree {
    /// `k = 3`, `k IS NULL`, `x < 6`, `id > 4`
    Meta(u64),
    Graph(&'static str, u64),
    Text(&'static str),
    Similar,
    Not(Box<Tree>),
    And(Box<Tree>, Box<Tree>),
    Or(Box<Tree>, Box<Tree>),
}

use Tree::{And, Graph, Meta, Not, Or, Similar, Text};

impl Tree {
    /// At most one text and one `similarity()` leaf: more is refused.
    fn random(rng: &mut Rng, depth: u32, engine: &mut [bool; 2]) -> Self {
        let pick = if depth == 0 { 0 } else { rng.below(10) };
        match pick {
            0..=2 => Self::leaf(rng, engine),
            3..=5 => Not(Box::new(Self::random(rng, depth - 1, engine))),
            _ => {
                let left = Box::new(Self::random(rng, depth - 1, engine));
                let right = Box::new(Self::random(rng, depth - 1, engine));
                if pick < 8 {
                    And(left, right)
                } else {
                    Or(left, right)
                }
            }
        }
    }

    fn leaf(rng: &mut Rng, engine: &mut [bool; 2]) -> Self {
        match rng.below(8) {
            0..=2 => Graph(rng.either("R", "S"), rng.below(1 << 40)),
            3 if !std::mem::replace(&mut engine[0], true) => Text(rng.either("red", "blue")),
            4 if !std::mem::replace(&mut engine[1], true) => Similar,
            _ => Meta(rng.below(4)),
        }
    }

    /// The tree as a WHERE, each field qualified by `q`.
    fn sql(&self, q: &str) -> String {
        match self {
            Meta(0) => format!("{q}k = 3"),
            Meta(1) => format!("{q}k IS NULL"),
            Meta(2) => format!("{q}x < 6"),
            Meta(_) => format!("{q}id > 4"),
            Graph(label, n) => format!("MATCH (a{n})-[:{label}]->(b{n})"),
            Text(word) => format!("{q}body MATCH '{word}'"),
            Similar => format!("similarity({q}vector, $v) > 0.7"),
            Not(inner) => format!("NOT ({})", inner.sql(q)),
            And(l, r) => format!("({} AND {})", l.sql(q), r.sql(q)),
            Or(l, r) => format!("({} OR {})", l.sql(q), r.sql(q)),
        }
    }

    /// Three-valued, `None` for unknown.
    fn holds(&self, id: u64) -> Option<bool> {
        match self {
            Meta(0) => k_of(id).map(|k| k == 3),
            Meta(1) => Some(k_of(id).is_none()),
            Meta(2) => Some(x_of(id) < 6),
            Meta(_) => Some(id > 4),
            Graph(label, _) => Some(edges(label).iter().any(|(from, _)| *from == id)),
            Text(word) => Some(words(id).split(' ').any(|w| w == *word)),
            Similar => Some(id <= 4),
            Not(inner) => inner.holds(id).map(|held| !held),
            And(l, r) => match (l.holds(id), r.holds(id)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Or(l, r) => match (l.holds(id), r.holds(id)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
        }
    }

    /// Whether an `AND`-ed text `MATCH` makes the statement a text search,
    /// which a ranked search fuses with instead of filtering by.
    fn ranks_text(&self) -> bool {
        match self {
            Text(_) => true,
            And(l, r) => l.ranks_text() || r.ranks_text(),
            _ => false,
        }
    }
}

fn point(id: u64) -> Point {
    let mut payload = json!({"x": x_of(id), "body": words(id)});
    if k_of(id).is_some() || id.is_multiple_of(2) {
        payload["k"] = json!(k_of(id));
    }
    let mut point = Point::new(id, vector(id), Some(payload));
    let sparse = SparseVector::new(vec![(1, f32::from(u16::try_from(id).unwrap()))]);
    point.sparse_vectors = Some(BTreeMap::from([(String::new(), sparse)]));
    point
}

/// `c`, and `i`: the same rows and edges, `k` and `x` indexed.
fn fixture() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["c", "i"] {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: get");
        collection
            .upsert((1..=ROWS).map(point).collect::<Vec<_>>())
            .expect("test: upsert");
        for (n, label) in ["R", "S"].into_iter().enumerate() {
            for (from, to) in edges(label) {
                let id = u64::try_from(n).unwrap() * 100 + from;
                let edge = GraphEdge::new(id, *from, *to, label).expect("test: edge");
                collection.add_edge(edge).expect("test: add edge");
            }
        }
    }
    for field in ["k", "x"] {
        let sql = format!("CREATE INDEX ON i ({field})");
        db.execute_query(&Parser::parse(&sql).expect("test: ddl"), &HashMap::new())
            .expect("test: index");
    }
    (dir, db)
}

fn params() -> HashMap<String, Value> {
    HashMap::from([
        ("v".to_string(), json!([1.0, 0.0])),
        ("w".to_string(), json!([0.0, 1.0])),
        ("s".to_string(), json!({"1": 1.0})),
    ])
}

fn ids(db: &Database, sql: &str) -> Vec<u64> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let rows = db
        .execute_query(&query, &params())
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows.iter().map(|row| row.point.id).collect()
}

fn aggregate(db: &Database, sql: &str) -> Value {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    db.execute_aggregate(&query, &params())
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// The searches a tree may stand beside, each admitting every row alone: a
/// ranking fuses with one text `MATCH`, and only a `NEAR` without a
/// `similarity()` threshold does.
fn searches(tree: &Tree) -> Vec<&'static str> {
    let text = tree.ranks_text();
    let similar = tree.sql("").contains("similarity");
    let mut all = vec![""];
    if !text {
        all.extend([
            "similarity(vector, $v) > -1 AND ",
            "vector NEAR $v AND ",
            "vector SPARSE_NEAR $s AND ",
            "vector NEAR $v AND vector SPARSE_NEAR $s AND ",
        ]);
    }
    if !text && !similar {
        all.extend([
            "body MATCH 'all' AND ",
            "vector NEAR $v AND body MATCH 'all' AND ",
            "vector NEAR_FUSED [$v, $w] AND ",
        ]);
    }
    all
}

fn check(db: &Database, tree: &Tree) {
    if tree.ranks_text() && tree.sql("").contains("similarity") {
        return; // refused: see `searches`
    }
    let held: Vec<u64> = (1..=ROWS)
        .filter(|id| tree.holds(*id) == Some(true))
        .collect();
    let mut by_x = held.clone();
    by_x.sort_by_key(|id| x_of(*id));
    let filter = tree.sql("");
    for from in ["c", "i"] {
        let sql = format!("SELECT x, COUNT(*) FROM {from} WHERE {filter} GROUP BY x LIMIT 50");
        let groups = aggregate(db, &sql);
        assert_eq!(groups.as_array().map(Vec::len), Some(held.len()), "{sql}");
        for search in searches(tree) {
            let sql = format!("SELECT COUNT(*) FROM {from} WHERE {search}{filter}");
            assert_eq!(aggregate(db, &sql)["count"], json!(held.len()), "{sql}");
            for limit in [1, 3, 50] {
                let sql = format!("SELECT * FROM {from} WHERE {search}{filter} LIMIT {limit}");
                let got = ids(db, &sql);
                let distinct: HashSet<u64> = got.iter().copied().collect();
                assert_eq!(
                    got.len(),
                    held.len().min(limit),
                    "{sql}: {got:?} of {held:?}"
                );
                assert_eq!(distinct.len(), got.len(), "{sql}: {got:?}");
                assert!(
                    got.iter().all(|id| held.contains(id)),
                    "{sql}: {got:?} of {held:?}"
                );
                let sql =
                    format!("SELECT * FROM {from} WHERE {search}{filter} ORDER BY x LIMIT {limit}");
                let page = &by_x[..by_x.len().min(limit)];
                assert_eq!(ids(db, &sql), page, "{sql}");
            }
        }
    }
    for join in ["JOIN", "LEFT JOIN"] {
        let sql = format!(
            "SELECT c.id FROM c {join} i ON c.id = i.id WHERE {} LIMIT 50",
            tree.sql("c.")
        );
        let mut got = ids(db, &sql);
        got.sort_unstable();
        assert_eq!(got, held, "{sql}");
    }
}

#[test]
fn every_path_answers_the_rows_a_random_where_holds_for() {
    let (_dir, db) = fixture();
    let mut rng = Rng(17);
    for _ in 0..TREES {
        let tree = Tree::random(&mut rng, 4, &mut [false; 2]);
        check(&db, &tree);
        // The same tree within a required graph predicate: the anchored fetch.
        let anchored = And(Box::new(Graph("S", 0)), Box::new(tree));
        check(&db, &anchored);
    }
}

/// `k` is `null` on ids 2 and 8 and absent on 5: `NOT (k = 3 AND MATCH)`
/// is unknown there when the row starts the pattern, true when it does not.
#[test]
fn a_negated_conjunction_keeps_the_rows_its_graph_side_admits() {
    let (_dir, db) = fixture();
    let meta = || Box::new(Meta(0));
    let graph = || Box::new(Graph("R", 1));
    let not = |tree| Not(Box::new(tree));
    for tree in [
        not(And(meta(), graph())),
        not(And(graph(), meta())),
        not(Or(meta(), graph())),
        not(And(Box::new(not(Meta(0))), graph())),
        not(And(meta(), Box::new(not(Graph("R", 1))))),
        not(not(And(meta(), graph()))),
        not(not(Or(meta(), graph()))),
        And(Box::new(Meta(2)), Box::new(not(And(meta(), graph())))),
        not(And(meta(), Box::new(Text("blue")))),
        not(And(meta(), Box::new(Similar))),
    ] {
        check(&db, &tree);
    }
}
