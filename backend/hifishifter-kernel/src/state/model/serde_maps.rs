//! Deterministic (key-sorted) serde encoding of `HashMap<String, _>` fields.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Writes a `HashMap` as a JSON object **sorted by key**, so equal content always encodes to
/// equal bytes (`restore_digest` of `EditState::encode` depends on it). Not a `BTreeMap`:
/// the type is used in many `&HashMap` signatures and only the encoding needs to be
/// deterministic. Rationale in docs.
fn serialize_sorted_map<S, V>(map: &HashMap<String, V>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
    V: Serialize,
{
    use serde::ser::SerializeMap as _;
    let mut state = serializer.serialize_map(Some(map.len()))?;
    let mut keys = map.keys().collect::<Vec<_>>();
    keys.sort_unstable();
    for key in keys {
        state.serialize_entry(key, &map[key])?;
    }
    state.end()
}

fn deserialize_sorted_map<'de, D, V>(deserializer: D) -> Result<HashMap<String, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: Deserialize<'de>,
{
    HashMap::<String, V>::deserialize(deserializer)
}

/// Deterministic encoding of `extra_params` (see `serialize_sorted_map`).
pub(crate) mod sorted_f64_map {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        map: &HashMap<String, f64>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serialize_sorted_map(map, serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<HashMap<String, f64>, D::Error> {
        deserialize_sorted_map(deserializer)
    }
}

/// Deterministic encoding of `extra_curves` (see `serialize_sorted_map`).
pub(crate) mod sorted_curve_map {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        map: &HashMap<String, Vec<f32>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serialize_sorted_map(map, serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<HashMap<String, Vec<f32>>, D::Error> {
        deserialize_sorted_map(deserializer)
    }
}
