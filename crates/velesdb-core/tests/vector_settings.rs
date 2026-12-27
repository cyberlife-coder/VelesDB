#![cfg(feature = "persistence")]
//! `Database::create_vector_collection_with_settings`: the settings given
//! are the collection's from its creation on, the others the engine's.

use tempfile::TempDir;
use velesdb_core::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};
use velesdb_core::{
    Database, DistanceMetric, Error, HnswOverrides, Result, StorageMode, VectorSettings,
};

fn create(db: &Database, settings: VectorSettings) -> Result<()> {
    let (metric, mode) = (DistanceMetric::Cosine, StorageMode::SQ8);
    db.create_vector_collection_with_settings("docs", 4, metric, mode, settings)
}

fn streaming() -> VectorSettings {
    let mut settings = VectorSettings::default();
    settings.deferred_indexing = Some(DeferredIndexerConfig {
        enabled: true,
        merge_threshold: 64,
        ..DeferredIndexerConfig::default()
    });
    settings.async_index_builder = Some(AsyncIndexBuilderConfig {
        merge_threshold: 500,
        ..AsyncIndexBuilderConfig::default()
    });
    settings
}

#[test]
fn the_factor_alone_pins_no_hnsw_parameter() {
    for m in [None, Some(12)] {
        let dir = TempDir::new().expect("test: temp dir");
        let db = Database::open(dir.path()).expect("test: open");
        let mut settings = VectorSettings::default();
        settings.pq_rescore_oversampling = Some(8);
        settings.hnsw = HnswOverrides {
            m,
            ..HnswOverrides::default()
        };
        create(&db, settings).expect("test: create");

        let config = db.get_vector_collection("docs").expect("made").config();
        assert_eq!(config.pq_rescore_oversampling, Some(8));
        assert_eq!(config.hnsw_params.map(|set| set.max_connections), m);
        assert!(config
            .hnsw_params
            .is_none_or(|set| set.storage_mode == StorageMode::SQ8));
        assert!(config.deferred_indexing.is_none() && config.async_index_builder.is_none());
    }
}

/// Both streaming settings run on the new collection, and after an open.
#[test]
fn the_streaming_settings_are_in_force_at_once_and_kept() {
    let dir = TempDir::new().expect("test: temp dir");
    for opened in ["created", "opened again"] {
        let db = Database::open(dir.path()).expect("test: open");
        if opened == "created" {
            create(&db, streaming()).expect("test: create");
        }
        let docs = db.get_vector_collection("docs").expect("made");
        let (config, asked) = (docs.config(), streaming());
        assert_eq!(
            config.deferred_indexing, asked.deferred_indexing,
            "{opened}"
        );
        assert_eq!(
            config.async_index_builder, asked.async_index_builder,
            "{opened}"
        );
        assert!(docs.pending_reopen().is_empty(), "{opened}");
    }
}

#[test]
fn a_parameter_out_of_range_creates_nothing() {
    let dir = TempDir::new().expect("test: temp dir");
    let db = Database::open(dir.path()).expect("test: open");
    let mut settings = streaming();
    settings.hnsw.alpha = Some(0.5);

    let refused = create(&db, settings).expect_err("alpha is below 1");
    assert!(matches!(refused, Error::Config(_)), "{refused}");
    assert!(db.list_collections().is_empty());
    create(&db, streaming()).expect("the name is free");
}
