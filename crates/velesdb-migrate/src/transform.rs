//! Data transformation utilities.

use std::collections::HashMap;

use crate::connectors::ExtractedPoint;

/// Transforms extracted data before loading.
pub struct Transformer {
    /// Field mappings (source -> dest).
    field_mappings: HashMap<String, String>,
}

impl Transformer {
    /// Create a new transformer.
    #[must_use]
    pub fn new(field_mappings: HashMap<String, String>) -> Self {
        Self { field_mappings }
    }

    /// Transform a batch of points.
    #[must_use]
    pub fn transform_batch(&self, points: Vec<ExtractedPoint>) -> Vec<ExtractedPoint> {
        points
            .into_iter()
            .map(|p| self.transform_point(p))
            .collect()
    }

    /// Transform a single point.
    #[must_use]
    pub fn transform_point(&self, mut point: ExtractedPoint) -> ExtractedPoint {
        if !self.field_mappings.is_empty() {
            let mut new_payload = HashMap::new();

            for (key, value) in point.payload.drain() {
                let new_key = self.field_mappings.get(&key).cloned().unwrap_or(key);
                new_payload.insert(new_key, value);
            }

            point.payload = new_payload;
        }

        point
    }
}

impl Default for Transformer {
    fn default() -> Self {
        Self::new(HashMap::new())
    }
}

#[cfg(test)]
#[path = "transform_tests.rs"]
mod tests;
