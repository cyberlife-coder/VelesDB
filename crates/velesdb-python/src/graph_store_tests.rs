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
