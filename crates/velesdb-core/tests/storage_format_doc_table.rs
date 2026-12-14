#![cfg(feature = "persistence")]
//! The creation-path table of `docs/STORAGE_FORMAT.md`, held to `config.json`.
//!
//! The page says, for each way of creating a vector collection, what the
//! collection's `config.json` holds under `pq_rescore_oversampling` and
//! whether it carries `hnsw_params`. Each case here creates a collection
//! through one of the core paths a row names, reads the file back, and
//! requires that row to print what was read and to name the path.
//!
//! The REST paths of the table are the server's: it creates through
//! `create_vector_collection_with_overrides` with `None` for the factor, so
//! their rows follow the core rows held here.

use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;
use velesdb_core::{
    Database, DistanceMetric, HnswOverrides, HnswParams, StorageMode, VectorCollection, VelesConfig,
};

const PAGE: &str = include_str!("../../../docs/STORAGE_FORMAT.md");
const HEADER: &str = "| Created through | `pq_rescore_oversampling` | `hnsw_params` |";
const DIMENSION: usize = 8;
/// The factor a case passes as `Some(n)`; the page writes it `n`.
const FACTOR: u32 = 7;

/// A database, with or without an `[hnsw]` section that sets `m`.
fn database(directory: &Path, hnsw_section: bool) -> Database {
    let mut config = VelesConfig::default();
    if hnsw_section {
        config.hnsw.m = Some(24);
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

/// One creation path: the row of the page that names it, the name the row
/// gives it, and how to create through it in `directory` under `name`.
struct Case {
    row: &'static str,
    path: &'static str,
    hnsw_section: bool,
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

const COSINE: DistanceMetric = DistanceMetric::Cosine;
const FULL: StorageMode = StorageMode::Full;

const NO_SECTION: &str =
    "`Database::create_vector_collection`, `create_vector_collection_with_options`";
const SECTION: &str = "The same calls on a database whose configuration";
const NULL_PRESENT: &str = "REST `POST /collections` with `hnsw_m`";
const FACTOR_PRESENT: &str = "`create_vector_collection_with_overrides`, `create_vector_collection_with_params` and `VectorCollection::create_with_params` given `Some(n)`";

/// Every core path of the table, once per row it falls under.
const CASES: &[Case] = &[
    Case {
        row: NO_SECTION,
        path: "`Database::create_vector_collection`",
        hnsw_section: false,
        create: |db, _, name| db.create_vector_collection(name, DIMENSION, COSINE),
    },
    Case {
        row: NO_SECTION,
        path: "`create_vector_collection_with_options`",
        hnsw_section: false,
        create: |db, _, name| {
            db.create_vector_collection_with_options(name, DIMENSION, COSINE, FULL)
        },
    },
    Case {
        row: NO_SECTION,
        path: "`create_vector_collection_with_overrides`",
        hnsw_section: false,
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
        row: SECTION,
        path: "The same calls",
        hnsw_section: true,
        create: |db, _, name| db.create_vector_collection(name, DIMENSION, COSINE),
    },
    Case {
        row: SECTION,
        path: "The same calls",
        hnsw_section: true,
        create: |db, _, name| {
            db.create_vector_collection_with_options(name, DIMENSION, COSINE, FULL)
        },
    },
    Case {
        row: SECTION,
        path: "The same calls",
        hnsw_section: true,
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
        row: SECTION,
        path: "`VectorCollection::create_with_hnsw_params`",
        hnsw_section: false,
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
        row: NULL_PRESENT,
        path: "`Database::create_vector_collection_with_hnsw`",
        hnsw_section: false,
        create: |db, _, name| {
            db.create_vector_collection_with_hnsw(name, DIMENSION, COSINE, FULL, Some(16), None)
        },
    },
    Case {
        row: NULL_PRESENT,
        path: "`Database::create_vector_collection_with_hnsw`",
        hnsw_section: false,
        create: |db, _, name| {
            db.create_vector_collection_with_hnsw(name, DIMENSION, COSINE, FULL, None, None)
        },
    },
    Case {
        row: NULL_PRESENT,
        path: "`VectorCollection::create_with_hnsw`",
        hnsw_section: false,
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
        row: NULL_PRESENT,
        path: "`create_vector_collection_with_overrides`",
        hnsw_section: false,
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
        row: NULL_PRESENT,
        path: "`create_vector_collection_with_params`",
        hnsw_section: false,
        create: |db, _, name| {
            db.create_vector_collection_with_params(name, DIMENSION, COSINE, FULL, params(), None)
        },
    },
    Case {
        row: NULL_PRESENT,
        path: "`VectorCollection::create_with_params`",
        hnsw_section: false,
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
        row: FACTOR_PRESENT,
        path: "`create_vector_collection_with_overrides`",
        hnsw_section: false,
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
        row: FACTOR_PRESENT,
        path: "`create_vector_collection_with_overrides`",
        hnsw_section: false,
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
        row: FACTOR_PRESENT,
        path: "`create_vector_collection_with_params`",
        hnsw_section: false,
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
        row: FACTOR_PRESENT,
        path: "`VectorCollection::create_with_params`",
        hnsw_section: false,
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
fn every_core_path_writes_what_its_row_prints() {
    let rows = rows();
    for (index, case) in CASES.iter().enumerate() {
        let directory = TempDir::new().unwrap();
        let db = database(directory.path(), case.hnsw_section);
        let name = format!("c{index}");
        let collection = directory.path().join(&name);
        (case.create)(&db, &collection, &name)
            .unwrap_or_else(|e| panic!("case {index}: {} refused: {e}", case.path));
        let (factor, params) = cells(&collection);
        let row = rows
            .iter()
            .find(|row| row[0].starts_with(case.row))
            .unwrap_or_else(|| panic!("no row starts with {:?}", case.row));
        assert!(
            row[0].contains(case.path),
            "case {index}: the row {:?} does not name {}",
            case.row,
            case.path
        );
        assert_eq!(
            (row[1].as_str(), row[2].as_str()),
            (factor.as_str(), params.as_str()),
            "case {index}: {} wrote ({factor}, {params}); the row {:?} prints otherwise",
            case.path,
            case.row
        );
    }
}
