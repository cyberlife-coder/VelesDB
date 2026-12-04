//! Source rows use point IDs and payload paths. Aggregate rows expose only
//! the fields published by the grouper, including literal dotted keys.
use super::super::{grouping::row_field, GroupOutput};
use crate::SearchResult;
use serde_json::Value;

pub(super) type FieldReader<R> = fn(&R, &str) -> Value;

pub(super) trait WindowRow {
    fn score(&self) -> f32;
    fn set_rank(&mut self, alias: &str, rank: u64);
}

impl WindowRow for SearchResult {
    fn score(&self) -> f32 {
        self.score
    }

    fn set_rank(&mut self, alias: &str, rank: u64) {
        let row = self
            .point
            .payload
            .get_or_insert_with(|| Value::Object(serde_json::Map::new()));
        write_rank(row, alias, rank);
    }
}

impl WindowRow for GroupOutput {
    fn score(&self) -> f32 {
        self.score
    }

    fn set_rank(&mut self, alias: &str, rank: u64) {
        write_rank(&mut self.row, alias, rank);
    }
}

fn write_rank(row: &mut Value, alias: &str, rank: u64) {
    if let Some(fields) = row.as_object_mut() {
        fields.insert(alias.to_owned(), Value::from(rank));
    }
}

pub(super) fn group_field(group: &GroupOutput, name: &str) -> Value {
    row_field(&group.row, name).cloned().unwrap_or(Value::Null)
}

pub(super) fn vector_group_field(group: &GroupOutput, name: &str) -> Value {
    if name == "id" {
        return Value::from(group.id);
    }
    group_field(group, name)
}

pub(crate) fn grouped_search_field(row: &SearchResult, name: &str) -> Value {
    super::super::json_path::ProjectedField::group_input(name)
        .read(row)
        .into_owned()
}
