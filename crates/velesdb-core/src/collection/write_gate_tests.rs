//! The structural half of the directory gate (`index/dir_life.rs`).
//!
//! Every `pub` method of a collection type either enters the gate, directly
//! (`self.alive()`) or through a method that does, or is listed below as
//! taking no write, with the reason. A new write method that skips the gate
//! fails this test by name; so does a listed method that has started to
//! gate, or that no longer exists.
//!
//! The scan reads the sources of `src/collection`: comments and literals are
//! blanked first, so a mention of `.alive()` in either does not count. A call
//! counts as a delegation when it is `self.m(..)` (the same type),
//! `self.inner.m(..)` or `self.inner().m(..)` (the wrapped `Collection`), or
//! an `AnyCollection` arm `Self::Kind(c) => c.m(..)` / `c.inner.m(..)`.

use std::collections::BTreeSet;
use std::path::Path;

/// The collection types whose `pub` methods are checked.
const TYPES: &[&str] = &[
    "Collection",
    "VectorCollection",
    "GraphCollection",
    "MetadataCollection",
    "AnyCollection",
];

/// `pub` methods that take no write, by type, grouped by reason.
const READ_ONLY: &[(&str, &str)] = &[
    // reads points, payloads and counts.
    (
        "Collection",
        "all_ids all_point_ids get get_node_payload is_empty len node_is_stored",
    ),
    ("Collection", "scroll_batch try_get"),
    (
        "VectorCollection",
        "all_ids all_point_ids edge_exists get is_empty len max_edge_id",
    ),
    ("VectorCollection", "scroll_batch"),
    (
        "GraphCollection",
        "all_node_ids get get_edge get_node_payload has_edge is_empty len",
    ),
    ("GraphCollection", "node_is_stored scroll_batch"),
    (
        "MetadataCollection",
        "all_ids get is_empty len scroll_batch",
    ),
    (
        "AnyCollection",
        "edge_exists get is_empty max_edge_id point_count try_get",
    ),
    // reads configuration, statistics and index metadata.
    (
        "Collection",
        "analyze config get_stats graph_schema guard_rails has_embeddings",
    ),
    (
        "Collection",
        "has_property_index has_range_index has_secondary_index indexed_field_names",
    ),
    (
        "Collection",
        "indexes_memory_usage is_metadata_only list_indexes secondary_index_lookup",
    ),
    (
        "VectorCollection",
        "analyze config diagnostics dimension get_stats guard_rails",
    ),
    (
        "VectorCollection",
        "has_property_index has_range_index has_secondary_index",
    ),
    (
        "VectorCollection",
        "indexes_memory_usage is_metadata_only list_indexes metric name",
    ),
    (
        "VectorCollection",
        "order_by_index_advice pending_reopen storage_mode",
    ),
    ("VectorCollection", "validate_points_for_upsert"),
    (
        "GraphCollection",
        "diagnostics has_embeddings metrics name schema",
    ),
    (
        "MetadataCollection",
        "config diagnostics is_metadata_only name",
    ),
    ("AnyCollection", "config diagnostics is_metadata_only name"),
    // walks edges.
    (
        "Collection",
        "edge_count get_all_edges get_edges_by_label get_incoming_edges",
    ),
    (
        "Collection",
        "get_incoming_edges_bounded get_node_degree get_outgoing_edges",
    ),
    (
        "Collection",
        "get_outgoing_edges_bounded traverse_bfs_config traverse_bfs_parallel",
    ),
    ("Collection", "traverse_dfs_config"),
    ("VectorCollection", "get_outgoing_edges traverse_bfs"),
    (
        "GraphCollection",
        "edge_count get_edges get_incoming get_incoming_bounded get_outgoing",
    ),
    (
        "GraphCollection",
        "get_outgoing_bounded node_degree traverse_bfs traverse_bfs_parallel",
    ),
    ("GraphCollection", "traverse_dfs"),
    ("AnyCollection", "get_outgoing_edges"),
    // searches.
    (
        "Collection",
        "hybrid_search hybrid_search_with_filter multi_query_search",
    ),
    (
        "Collection",
        "multi_query_search_ids search search_batch_parallel search_batch_with_filters",
    ),
    (
        "Collection",
        "search_by_embedding search_ids search_with_ef search_with_filter",
    ),
    (
        "Collection",
        "search_with_quality text_search text_search_with_filter",
    ),
    (
        "VectorCollection",
        "hybrid_search hybrid_search_with_filter hybrid_search_with_rrf",
    ),
    (
        "VectorCollection",
        "hybrid_search_with_rrf_and_filter hybrid_sparse_search",
    ),
    (
        "VectorCollection",
        "hybrid_sparse_search_filtered multi_query_search multi_query_search_ids",
    ),
    (
        "VectorCollection",
        "search search_batch_parallel search_batch_with_filters search_dense",
    ),
    (
        "VectorCollection",
        "search_ids search_with_ef search_with_filter search_with_quality",
    ),
    (
        "VectorCollection",
        "search_with_quality_and_filter sparse_search sparse_search_with_filter",
    ),
    ("VectorCollection", "text_search text_search_with_filter"),
    ("GraphCollection", "search search_by_embedding"),
    ("MetadataCollection", "search text_search"),
    // runs a read query: a `velesql::Query` is a SELECT or a MATCH, and DML runs in
    // `Database`, through the gated writes.
    (
        "Collection",
        "execute_aggregate execute_match execute_match_with_context",
    ),
    (
        "Collection",
        "execute_match_with_similarity execute_query execute_query_str",
    ),
    (
        "Collection",
        "execute_query_with_client explain_analyze_query match_query_ordered",
    ),
    ("Collection", "match_results_to_search_results"),
    (
        "VectorCollection",
        "execute_aggregate execute_match execute_match_with_similarity",
    ),
    (
        "VectorCollection",
        "execute_query execute_query_str explain_analyze_query",
    ),
    ("VectorCollection", "match_query_ordered"),
    (
        "GraphCollection",
        "execute_match execute_match_with_similarity execute_query",
    ),
    (
        "GraphCollection",
        "execute_query_str explain_analyze_query match_query_ordered",
    ),
    ("MetadataCollection", "execute_query execute_query_str"),
    ("AnyCollection", "execute_aggregate execute_query_str"),
    // holds the auto-reindex manager in memory and touches no file.
    (
        "VectorCollection",
        "attach_auto_reindex auto_reindex_manager check_auto_reindex_divergence",
    ),
    ("VectorCollection", "detach_auto_reindex"),
    // views or converts the handle and touches no file.
    ("GraphCollection", "into_vector_view"),
    ("MetadataCollection", "into_vector_view"),
    (
        "AnyCollection",
        "as_graph as_graph_mut as_metadata as_metadata_mut as_vector as_vector_mut",
    ),
    (
        "AnyCollection",
        "into_graph into_metadata into_vector is_graph is_metadata is_vector",
    ),
];

type Key = (String, String);

struct Method {
    key: Key,
    public: bool,
    body: String,
}

#[test]
fn every_pub_collection_method_is_gated_or_declared_read_only() {
    let methods = scan_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/collection"));
    let gated = gated(&methods);
    let public: BTreeSet<Key> = methods
        .iter()
        .filter(|m| m.public)
        .map(|m| m.key.clone())
        .collect();
    let read_only = read_only();
    let undeclared: Vec<&Key> = public
        .iter()
        .filter(|k| !gated.contains(*k) && !read_only.contains(*k))
        .collect();
    assert!(
        undeclared.is_empty(),
        "pub methods that neither enter the directory gate nor are declared read-only: \
         {undeclared:?}"
    );
    let stale: Vec<&Key> = read_only
        .iter()
        .filter(|k| !public.contains(*k) || gated.contains(*k))
        .collect();
    assert!(
        stale.is_empty(),
        "READ_ONLY entries that are gated or are no pub method: {stale:?}"
    );
}

/// A reported write is in no other: the observer it tells once it left the
/// gate would run in the gate of the one around it.
#[test]
fn no_reported_write_is_made_inside_the_gate() {
    let methods = scan_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/collection"));
    assert_eq!(reported_inside(&methods), BTreeSet::new());

    let nested = scan_source(
        "\nimpl Collection {
    fn run_write(&self) { let _alive = self.alive()?; }
    pub fn told(&self) { self.run_write(|| self.rows()) }
    fn rows(&self) {}
    pub fn gated(&self) { let _alive = self.alive()?; self.through(); }
    fn through(&self) { self.told(); }
    pub fn twice(&self) { self.run_write(|| self.through()) }
}
",
    );
    let told = ("Collection".to_string(), "told".to_string());
    assert_eq!(reported_inside(&nested), BTreeSet::from([told]));
}

/// The methods that report a write and are called, however far down, by
/// one that is in the gate: what a method that enters it calls, and what
/// one that reports calls in its write.
fn reported_inside(methods: &[Method]) -> BTreeSet<Key> {
    const REPORTS: &str = ".run_write(";
    let inside = |m: &Method| match m.body.split_once(REPORTS) {
        Some((_, write)) => delegations(&m.key.0, write),
        None if m.body.contains(".alive()") => delegations(&m.key.0, &m.body),
        None => Vec::new(),
    };
    let mut pending: Vec<Key> = methods.iter().flat_map(inside).collect();
    let mut reached = BTreeSet::new();
    let mut reporting = BTreeSet::new();
    while let Some(key) = pending.pop() {
        if !reached.insert(key.clone()) {
            continue;
        }
        for method in methods.iter().filter(|m| m.key == key) {
            if method.body.contains(REPORTS) {
                reporting.insert(key.clone());
            }
            pending.extend(delegations(&key.0, &method.body));
        }
    }
    reporting
}

#[test]
fn the_scan_reads_gates_and_delegations_and_skips_literals() {
    let src = r##"
impl Collection {
    pub fn writes(&self) -> Result<()> {
        let _alive = self.alive()?;
        Ok(())
    }
    pub fn mentions(&self) -> &str {
        // self.alive() in a comment is no gate
        "self.alive()"
    }
    pub fn raw(&self) -> &str {
        r#"self.alive() "#
    }
    pub fn calls<F: Fn(u64) -> bool>(&'_ self, _f: F) -> Result<()> {
        let c = '"';
        self
            .writes()
    }
    pub fn assoc() -> Self {
        Self::new()
    }
}
impl GraphCollection {
    pub fn wraps(&self) -> Result<()> {
        self.inner.calls()
    }
    pub fn matches(&self) -> bool {
        match self.wraps() {
            Ok(()) => true,
            Err(_) => false,
        }
    }
}
impl AnyCollection {
    pub fn arms(&self) -> Result<()> {
        match self {
            Self::Graph(c) => c.wraps(),
            Self::Vector(c) => c.inner.mentions(),
        }
    }
}
"##;
    let methods = scan_source(src);
    let gated: BTreeSet<String> = gated(&methods)
        .into_iter()
        .map(|(t, m)| format!("{t}::{m}"))
        .collect();
    let expected = [
        "AnyCollection::arms",
        "Collection::calls",
        "Collection::writes",
        "GraphCollection::matches",
        "GraphCollection::wraps",
    ];
    assert_eq!(gated, expected.iter().map(ToString::to_string).collect());
    assert_eq!(
        methods.len(),
        7,
        "a function without a receiver is no method"
    );
}

fn read_only() -> BTreeSet<Key> {
    READ_ONLY
        .iter()
        .flat_map(|(ty, names)| {
            names
                .split_whitespace()
                .map(move |name| ((*ty).to_string(), name.to_string()))
        })
        .collect()
}

/// The methods that enter the gate, directly or through a delegation.
fn gated(methods: &[Method]) -> BTreeSet<Key> {
    let mut gated: BTreeSet<Key> = methods
        .iter()
        .filter(|m| m.body.contains(".alive()"))
        .map(|m| m.key.clone())
        .collect();
    loop {
        let more: Vec<Key> = methods
            .iter()
            .filter(|m| !gated.contains(&m.key))
            .filter(|m| {
                delegations(&m.key.0, &m.body)
                    .iter()
                    .any(|k| gated.contains(k))
            })
            .map(|m| m.key.clone())
            .collect();
        if more.is_empty() {
            return gated;
        }
        gated.extend(more);
    }
}

/// The methods a body calls, by the shapes the module doc lists.
fn delegations(ty: &str, body: &str) -> Vec<Key> {
    let mut out: Vec<Key> = Vec::new();
    let mut add = |prefix: &str, target: &str| {
        out.extend(
            calls_after(body, prefix)
                .into_iter()
                .map(|m| (target.to_string(), m)),
        );
    };
    add("self.", ty);
    add("self.inner.", "Collection");
    add("self.inner().", "Collection");
    for kind in ["Vector", "Graph", "Metadata"] {
        add(
            &format!("Self::{kind}(c)=>c."),
            &format!("{kind}Collection"),
        );
        add(&format!("Self::{kind}(c)=>c.inner."), "Collection");
    }
    out
}

/// The names `prefix name(` calls, where `prefix` starts no longer word.
fn calls_after(body: &str, prefix: &str) -> Vec<String> {
    body.match_indices(prefix)
        .filter(|(at, _)| !body[..*at].ends_with(is_ident))
        .filter_map(|(at, _)| {
            let rest = &body[at + prefix.len()..];
            let name: String = rest.chars().take_while(|c| is_ident(*c)).collect();
            let called = rest[name.len()..].starts_with('(');
            (called && !name.is_empty()).then_some(name)
        })
        .collect()
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn scan_dir(dir: &Path) -> Vec<Method> {
    let mut methods = Vec::new();
    for entry in std::fs::read_dir(dir).expect("collection sources are readable") {
        let path = entry.expect("a directory entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            methods.extend(scan_dir(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !name.ends_with("_tests.rs")
            && name != "tests.rs"
        {
            let src = std::fs::read_to_string(&path).expect("a source file is UTF-8");
            methods.extend(scan_source(&src));
        }
    }
    methods
}

/// The methods with a receiver of every `impl <Type> {` block of `src`.
fn scan_source(src: &str) -> Vec<Method> {
    let code = format!("\n{}", blank(src));
    let mut methods = Vec::new();
    let mut at = 0;
    while let Some(found) = code[at..].find("\nimpl ") {
        let start = at + found + 1;
        let open = start + code[start..].find('{').expect("an impl block opens");
        let close = matching_brace(&code, open);
        let header = code[start + "impl ".len()..open].trim();
        let ty = header.rsplit("::").next().unwrap_or(header);
        if TYPES.contains(&ty) && !header.contains(' ') {
            methods.extend(methods_in(ty, &code[open + 1..close]));
        }
        at = close;
    }
    methods
}

/// The methods declared at the first indentation level of an impl block.
fn methods_in(ty: &str, block: &str) -> Vec<Method> {
    let mut methods = Vec::new();
    let mut offset = 0;
    for line in block.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let Some(decl) = line.strip_prefix("    ").filter(|l| !l.starts_with(' ')) else {
            continue;
        };
        let public = decl.starts_with("pub ");
        let Some((name, after)) = fn_name(decl) else {
            continue;
        };
        let from = start + "    ".len() + after;
        if let Some(body) = body_with_receiver(params(&block[from..])) {
            let key = (ty.to_string(), name);
            methods.push(Method { key, public, body });
        }
    }
    methods
}

/// The name of the `fn` a declaration line declares, if it declares one, and
/// where the name ends in `decl`.
fn fn_name(decl: &str) -> Option<(String, usize)> {
    let at = decl.find("fn ")?;
    let words = decl[..at].split_whitespace();
    let modifiers = [
        "pub",
        "pub(crate)",
        "pub(super)",
        "const",
        "async",
        "unsafe",
    ];
    if !words.into_iter().all(|w| modifiers.contains(&w)) {
        return None;
    }
    let name: String = decl[at + 3..]
        .chars()
        .take_while(|c| is_ident(*c))
        .collect();
    let after = at + 3 + name.len();
    (!name.is_empty()).then_some((name, after))
}

/// `after_name` from its parameter list on: generics (`<F: Fn(u64) -> T>`)
/// are skipped, an arrow's `>` closing nothing.
fn params(after_name: &str) -> &str {
    let mut depth = 0usize;
    let mut previous = ' ';
    for (i, c) in after_name.char_indices() {
        match c {
            '(' if depth == 0 => return &after_name[i..],
            '<' => depth += 1,
            '>' if previous != '-' => depth -= 1,
            _ => {}
        }
        previous = c;
    }
    ""
}

/// The compacted body of the `fn` whose parameter list opens `sig`, when its
/// first parameter is a `self` receiver.
fn body_with_receiver(sig: &str) -> Option<String> {
    if !takes_self(sig.get(1..)?) {
        return None;
    }
    let open = body_open(sig)?;
    Some(compact(&sig[open..=matching_brace(sig, open)]))
}

/// `code` without whitespace, except one space where it separates two words:
/// `match self.m()` must stay a call of `m`, not become `matchself.m()`.
fn compact(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut spaced = false;
    for c in code.chars() {
        if c.is_whitespace() {
            spaced = true;
            continue;
        }
        if spaced && is_ident(c) && out.ends_with(is_ident) {
            out.push(' ');
        }
        spaced = false;
        out.push(c);
    }
    out
}

/// Where the body of the `fn` whose parameter list opens `sig` opens;
/// `None` for a declaration without one.
fn body_open(sig: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in sig.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '{' | ';' if depth == 0 => return (c == '{').then_some(i),
            _ => {}
        }
    }
    None
}

/// Whether a parameter list (after its `(`) starts with a `self` receiver:
/// `self`, `mut self`, `&self`, `&mut self`, `&'a self`, `self: Arc<Self>`.
fn takes_self(params: &str) -> bool {
    let receiver = params.trim_start();
    let receiver = receiver.strip_prefix('&').unwrap_or(receiver);
    let receiver = match receiver.strip_prefix('\'') {
        Some(lifetime) => lifetime.split_once(' ').map_or(lifetime, |(_, rest)| rest),
        None => receiver,
    };
    let receiver = receiver.strip_prefix("mut ").unwrap_or(receiver);
    receiver.starts_with("self") && !receiver[4..].starts_with(is_ident)
}

/// The index of the `}` that closes the `{` at `open`.
fn matching_brace(code: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (i, c) in code[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 1 => return open + i,
            '}' => depth -= 1,
            _ => {}
        }
    }
    panic!("unbalanced braces in a collection source");
}

/// `src` with every comment and literal replaced by spaces (newlines kept).
fn blank(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < chars.len() {
        let end = literal_end(&chars, i);
        if end == i {
            out.push(chars[i]);
            i += 1;
        } else {
            out.extend(
                chars[i..end]
                    .iter()
                    .map(|&c| if c == '\n' { '\n' } else { ' ' }),
            );
            i = end;
        }
    }
    out
}

/// The end of the comment or literal that starts at `i`; `i` when none does.
fn literal_end(c: &[char], i: usize) -> usize {
    let raw_start = i == 0 || !is_ident(c[i - 1]);
    match (c[i], c.get(i + 1).copied()) {
        ('/', Some('/')) => c[i..]
            .iter()
            .position(|&x| x == '\n')
            .map_or(c.len(), |p| i + p),
        ('/', Some('*')) => block_comment_end(c, i),
        ('"', _) => string_end(c, i + 1),
        ('\'', _) => char_end(c, i),
        ('r', Some('"' | '#')) if raw_start => raw_string_end(c, i),
        _ => i,
    }
}

fn block_comment_end(c: &[char], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i + 1 < c.len() {
        match (c[i], c[i + 1]) {
            ('/', '*') => depth += 1,
            ('*', '/') if depth == 1 => return i + 2,
            ('*', '/') => depth -= 1,
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    c.len()
}

fn string_end(c: &[char], mut i: usize) -> usize {
    while i < c.len() && c[i] != '"' {
        i += if c[i] == '\\' { 2 } else { 1 };
    }
    (i + 1).min(c.len())
}

/// A char literal's end; `i` for a lifetime, which is no literal.
fn char_end(c: &[char], i: usize) -> usize {
    if c.get(i + 1) == Some(&'\\') {
        let from = (i + 3).min(c.len());
        return c[from..]
            .iter()
            .position(|&x| x == '\'')
            .map_or(i, |p| from + p + 1);
    }
    if c.get(i + 2) == Some(&'\'') {
        return i + 3;
    }
    i
}

/// A raw string's end; `i` for a raw identifier (`r#name`), which is none.
fn raw_string_end(c: &[char], i: usize) -> usize {
    let hashes = c[i + 1..].iter().take_while(|&&x| x == '#').count();
    let open = i + 1 + hashes;
    if c.get(open) != Some(&'"') {
        return i;
    }
    let close: Vec<char> = std::iter::once('"')
        .chain(std::iter::repeat_n('#', hashes))
        .collect();
    c[open + 1..]
        .windows(close.len())
        .position(|w| w == close.as_slice())
        .map_or(c.len(), |p| open + 1 + p + close.len())
}
