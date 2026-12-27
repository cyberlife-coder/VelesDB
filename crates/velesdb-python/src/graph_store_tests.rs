use super::*;

#[test]
fn test_streaming_config_defaults() {
    let config = StreamingConfig::new(Some(3), 10000, None, None, None);
    assert_eq!(config.max_depth, 3);
    assert_eq!(config.max_visited, 10000);
    assert!(config.relationship_types.is_none());
    assert!(config.limit.is_none());
    assert!(config.deadline_ms.is_none());
}

/// A depth left out is core's default depth, read from core.
#[test]
fn test_streaming_config_unset_depth_is_cores() {
    let config = StreamingConfig::new(None, 10000, None, None, None);
    let core = CoreStreamingConfig::default().max_depth;
    assert_eq!(Some(config.max_depth), usize::try_from(core).ok());
}

/// The traversal docstrings and stubs quote core's defaults by name, and
/// the value each quotes is that constant's: a default core changes turns
/// this red until the text follows it.
#[test]
fn test_traversal_docs_quote_cores_defaults() {
    use velesdb_core::collection::graph::{DEFAULT_MAX_DEPTH, DEFAULT_TRAVERSAL_LIMIT};
    let quoted = [
        format!("``DEFAULT_MAX_DEPTH``, {DEFAULT_MAX_DEPTH})"),
        format!("``DEFAULT_TRAVERSAL_LIMIT``, {DEFAULT_TRAVERSAL_LIMIT})"),
        format!(
            "``TraversalConfig::default``, {})",
            CoreTraversalConfig::default().min_depth
        ),
    ];
    let sources = [
        (
            "graph_collection.rs",
            include_str!("graph_collection.rs"),
            [3, 3, 1],
        ),
        (
            "__init__.pyi",
            include_str!("../python/velesdb/__init__.pyi"),
            [3, 2, 2],
        ),
    ];
    for (file, text, counts) in sources {
        for (quote, count) in quoted.iter().zip(counts) {
            assert_eq!(
                text.matches(quote.as_str()).count(),
                count,
                "{file}: {quote}"
            );
        }
        assert!(
            !text.contains("depth (default: 3)"),
            "{file}: an unquoted depth"
        );
        assert!(
            !text.contains("return (default: 100)"),
            "{file}: an unquoted limit"
        );
    }
}
