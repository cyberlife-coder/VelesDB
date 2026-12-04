//! Window AST compatibility. Postcard encoded the old item as a UTF-8 string
//! and one direction byte (0 or 1). The previously unrepresentable literal
//! field `similarity` uses directions 2 and 3. No field name is reserved.

use super::{WindowOrderBy, WindowOrderKey};
use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

const LEGACY_SCORE: &str = "similarity";
const LITERAL_FIELD: u8 = 2;

#[derive(Serialize)]
struct JsonOrder<'a> {
    key: &'a WindowOrderKey,
    descending: bool,
}

#[derive(Deserialize)]
struct JsonInput {
    key: Option<WindowOrderKey>,
    column: Option<String>,
    descending: bool,
}

fn legacy_key(column: String) -> WindowOrderKey {
    if column == LEGACY_SCORE {
        WindowOrderKey::Similarity
    } else {
        WindowOrderKey::Field(column)
    }
}

impl Serialize for WindowOrderBy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return JsonOrder {
                key: &self.key,
                descending: self.descending,
            }
            .serialize(serializer);
        }
        let (name, tag) = match &self.key {
            WindowOrderKey::Similarity => (LEGACY_SCORE, 0),
            WindowOrderKey::Field(name) if name == LEGACY_SCORE => (name.as_str(), LITERAL_FIELD),
            WindowOrderKey::Field(name) => (name.as_str(), 0),
        };
        (name, tag | u8::from(self.descending)).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WindowOrderBy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            let item = JsonInput::deserialize(deserializer)?;
            let key = match (item.key, item.column) {
                (Some(key), None) => key,
                (None, Some(column)) => legacy_key(column),
                (Some(_), Some(_)) => return Err(D::Error::custom("both key and column supplied")),
                (None, None) => return Err(D::Error::missing_field("key")),
            };
            return Ok(Self {
                key,
                descending: item.descending,
            });
        }
        let (name, tag) = <(String, u8)>::deserialize(deserializer)?;
        let key = match tag {
            0 | 1 => legacy_key(name),
            2 | 3 => WindowOrderKey::Field(name),
            _ => return Err(D::Error::custom("unknown window order direction tag")),
        };
        Ok(Self {
            key,
            descending: tag & 1 != 0,
        })
    }
}

#[cfg(test)]
#[path = "window_order_wire_tests.rs"]
mod tests;
