#![cfg(feature = "persistence")]
//! The creation-path table of `docs/STORAGE_FORMAT.md`, held to `config.json`.
//!
//! The page says, for each way of creating a vector collection, what the
//! collection's `config.json` holds under `pq_rescore_oversampling` and
//! whether it carries `hnsw_params`. Each case here creates a collection
//! through one of the core paths a row names, under an `[hnsw]` section or
//! none, reads the file back, and requires exactly one row to name the path
//! with its qualifier (no override or at least one, `None` or `Some(n)`, a
//! section that sets `m` or `ef_construction` or one that sets neither) and
//! that row to print what was read: the table cannot name a path twice.
//!
//! The REST paths of the table are the server's: it creates through
//! `create_vector_collection_with_settings`, so their rows follow the core
//! rows held here and in `vector_settings.rs`.

use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;
use velesdb_core::{
    Database, DistanceMetric, HnswOverrides, HnswParams, StorageMode, VectorCollection,
    VectorSettings, VelesConfig,
};

const PAGE: &str = include_str!("../../../docs/STORAGE_FORMAT.md");
const HEADER: &str = "| Created through | `pq_rescore_oversampling` | `hnsw_params` |";
const DIMENSION: usize = 8;
/// The factor a case passes as `Some(n)`; the page writes it `n`.
const FACTOR: u32 = 7;

/// The `[hnsw]` section of the database's configuration.
#[derive(Clone, Copy, Debug)]
enum Section {
    None,
    M,
    EfConstruction,
    /// A section that sets neither `m` nor `ef_construction`.
    MaxLayers,
}

fn database(directory: &Path, section: Section) -> Database {
    let mut config = VelesConfig::default();
    match section {
        Section::None => {}
        Section::M => config.hnsw.m = Some(24),
        Section::EfConstruction => config.hnsw.ef_construction = Some(300),
        Section::MaxLayers => config.hnsw.max_layers = 8,
    }
    Database::open_with_config(directory, config).expect("open the database")
}

/// The two keys of a collection's `config.json`, as the page's cells print them.
fn cells(collection: &Path) -> (String, String) {
    let text = std::fs::read_to_string(collection.join("config.json")).expect("read config.json");
    let config: Value = serde_json::from_str(&text).expect("parse config.json");
    let factor = match config.get("pq_rescore_oversampling") {
        Some(Value::Null) => "`null`".to_string(),
        Some(Value::Number(n)) if n.as_u64() == Some(u64::from(FACTOR)) => "`n`".to_string(),
        Some(Value::Number(n)) => format!("`{n}`"),
        other => panic!("pq_rescore_oversampling is {other:?}"),
    };
    let params = if config.get("hnsw_params").is_some() {
        "present"
    } else {
        "absent"
    };
    (factor, params.to_string())
}

/// One creation path: the words of the page that name it with its
/// qualifier, the `[hnsw]` section it runs under, and how to create through
/// it in `directory` under `name`.
struct Case {
    phrase: &'static str,
    section: Section,
    create: fn(&Database, &Path, &str) -> velesdb_core::Result<()>,
}

fn pinned_m() -> HnswOverrides {
    HnswOverrides {
        m: Some(16),
        ..HnswOverrides::default()
    }
}

fn params() -> HnswParams {
    HnswParams::auto(DIMENSION)
}

fn settings(hnsw: HnswOverrides) -> VectorSettings {
    let mut settings = VectorSettings::default();
    settings.hnsw = hnsw;
    settings
}

const COSINE: DistanceMetric = DistanceMetric::Cosine;
const FULL: StorageMode = StorageMode::Full;

const SECTION: &str = "The same calls on a database whose configuration has an `[hnsw]` section that sets `m` or `ef_construction`";
const NULL_PARAMS: &str = "`create_vector_collection_with_params` and `VectorCollection::create_with_params` given `None` for the factor";
const FACTOR_PRESENT: &str = "`create_vector_collection_with_overrides`, `create_vector_collection_with_params` and `VectorCollection::create_with_params` given `Some(n)`";

/// Every core path of the table, with and without an `[hnsw]` section that
/// moves it to another row.
const CASES: &[Case] = &[
    Case {
        phrase: "`Database::create_vector_collection`",
        section: Section::None,
        create: |db, _, name| db.create_vector_collection(name, DIMENSION, COSINE),
    },
    Case {
        phrase: "`create_vector_collection_with_options`",
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_options(name, DIMENSION, COSINE, FULL)
        },
    },
    Case {
        phrase: "`create_vector_collection_with_overrides` given no override and `None` for the factor",
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_overrides(
                name,
                DIMENSION,
                COSINE,
                FULL,
                HnswOverrides::default(),
                None,
            )
        },
    },
    Case {
        phrase: SECTION,
        section: Section::M,
        create: |db, _, name| db.create_vector_collection(name, DIMENSION, COSINE),
    },
    Case {
        phrase: SECTION,
        section: Section::M,
        create: |db, _, name| {
            db.create_vector_collection_with_options(name, DIMENSION, COSINE, FULL)
        },
    },
    Case {
        phrase: SECTION,
        section: Section::M,
        create: |db, _, name| {
            db.create_vector_collection_with_overrides(
                name,
                DIMENSION,
                COSINE,
                FULL,
                HnswOverrides::default(),
                None,
            )
        },
    },
    Case {
        phrase: "`VectorCollection::create_with_hnsw_params`",
        section: Section::None,
        create: |_, dir, _| {
            VectorCollection::create_with_hnsw_params(
                dir.to_path_buf(),
                DIMENSION,
                COSINE,
                FULL,
                params(),
            )
            .map(drop)
        },
    },
    Case {
        phrase: "`Database::create_vector_collection_with_hnsw`",
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_hnsw(name, DIMENSION, COSINE, FULL, Some(16), None)
        },
    },
    Case {
        phrase: "`Database::create_vector_collection_with_hnsw`",
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_hnsw(name, DIMENSION, COSINE, FULL, None, None)
        },
    },
    Case {
        phrase: "`VectorCollection::create_with_hnsw`",
        section: Section::None,
        create: |_, dir, _| {
            VectorCollection::create_with_hnsw(
                dir.to_path_buf(),
                "c",
                DIMENSION,
                COSINE,
                FULL,
                Some(16),
                None,
            )
            .map(drop)
        },
    },
    Case {
        phrase: "`create_vector_collection_with_overrides` given at least one override and `None` for the factor",
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_overrides(
                name,
                DIMENSION,
                COSINE,
                FULL,
                pinned_m(),
                None,
            )
        },
    },
    Case {
        phrase: NULL_PARAMS,
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_params(name, DIMENSION, COSINE, FULL, params(), None)
        },
    },
    Case {
        phrase: NULL_PARAMS,
        section: Section::None,
        create: |_, dir, _| {
            VectorCollection::create_with_params(
                dir.to_path_buf(),
                DIMENSION,
                COSINE,
                FULL,
                params(),
                None,
            )
            .map(drop)
        },
    },
    Case {
        phrase: FACTOR_PRESENT,
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_overrides(
                name,
                DIMENSION,
                COSINE,
                FULL,
                HnswOverrides::default(),
                Some(FACTOR),
            )
        },
    },
    Case {
        phrase: FACTOR_PRESENT,
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_overrides(
                name,
                DIMENSION,
                COSINE,
                FULL,
                pinned_m(),
                Some(FACTOR),
            )
        },
    },
    Case {
        phrase: FACTOR_PRESENT,
        section: Section::None,
        create: |db, _, name| {
            db.create_vector_collection_with_params(
                name,
                DIMENSION,
                COSINE,
                FULL,
                params(),
                Some(FACTOR),
            )
        },
    },
    Case {
        phrase: FACTOR_PRESENT,
        section: Section::None,
        create: |_, dir, _| {
            VectorCollection::create_with_params(
                dir.to_path_buf(),
                DIMENSION,
                COSINE,
                FULL,
                params(),
                Some(FACTOR),
            )
            .map(drop)
        },
    },
    Case {
        phrase: "`Database::create_vector_collection`",
        section: Section::MaxLayers,
        create: |db, _, name| db.create_vector_collection(name, DIMENSION, COSINE),
    },
    Case {
        phrase: "`create_vector_collection_with_options`",
        section: Section::MaxLayers,
        create: |db, _, name| db.create_vector_collection_with_options(name, DIMENSION, COSINE, FULL),
    },
    Case {
        phrase: "`create_vector_collection_with_overrides` given no override and `None` for the factor",
        section: Section::MaxLayers,
        create: |db, _, name| {
            db.create_vector_collection_with_overrides(name, DIMENSION, COSINE, FULL, HnswOverrides::default(), None)
        },
    },
    Case {
        phrase: "`create_vector_collection_with_settings` given neither an override nor the factor",
        section: Section::None,
        create: |db, _, name| {
            let settings = settings(HnswOverrides::default());
            db.create_vector_collection_with_settings(name, DIMENSION, COSINE, FULL, settings)
        },
    },
    Case {
        phrase: SECTION,
        section: Section::M,
        create: |db, _, name| {
            let settings = settings(HnswOverrides::default());
            db.create_vector_collection_with_settings(name, DIMENSION, COSINE, FULL, settings)
        },
    },
    Case {
        phrase: "`create_vector_collection_with_settings` given at least one override and no factor",
        section: Section::None,
        create: |db, _, name| {
            let settings = settings(pinned_m());
            db.create_vector_collection_with_settings(name, DIMENSION, COSINE, FULL, settings)
        },
    },
    Case {
        phrase: SECTION,
        section: Section::EfConstruction,
        create: |db, _, name| db.create_vector_collection(name, DIMENSION, COSINE),
    },
];

/// The rows of the page's table, as their three cells.
fn rows() -> Vec<[String; 3]> {
    let table = PAGE.split_once(HEADER).expect("the creation-path table").1;
    table
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            let cells: Vec<String> = line
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().to_string())
                .collect();
            [cells[0].clone(), cells[1].clone(), cells[2].clone()]
        })
        .collect()
}

#[test]
fn every_core_path_is_named_by_one_row_that_prints_what_it_writes() {
    let rows = rows();
    for (index, case) in CASES.iter().enumerate() {
        let directory = TempDir::new().unwrap();
        let db = database(directory.path(), case.section);
        let name = format!("c{index}");
        let collection = directory.path().join(&name);
        (case.create)(&db, &collection, &name)
            .unwrap_or_else(|e| panic!("case {index}: {} refused: {e}", case.phrase));
        let (factor, params) = cells(&collection);
        let naming: Vec<&[String; 3]> = rows
            .iter()
            .filter(|row| row[0].contains(case.phrase))
            .collect();
        assert_eq!(
            naming.len(),
            1,
            "case {index}: {} rows name {:?}",
            naming.len(),
            case.phrase
        );
        assert_eq!(
            (naming[0][1].as_str(), naming[0][2].as_str()),
            (factor.as_str(), params.as_str()),
            "case {index}: {:?} under {:?} wrote ({factor}, {params}); its row prints otherwise",
            case.phrase,
            case.section
        );
    }
}
