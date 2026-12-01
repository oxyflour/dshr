use std::collections::HashMap;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, value::RawValue};

// Keep member order inside loose fields. The locked SDK applies its schema
// order to known fields before DSH turns the resource result into text.
#[derive(Deserialize)]
#[serde(untagged)]
enum WireValue {
    Object(ResourceResult),
    Array(Vec<WireValue>),
    Atom(Value),
}

pub(super) struct ResourceResult {
    entries: Vec<(String, WireValue)>,
}

impl<'de> Deserialize<'de> for ResourceResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = ResourceResult;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ResourceResult, A::Error> {
                let mut positions = HashMap::<String, usize>::new();
                let mut entries: Vec<(String, WireValue)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, WireValue>()? {
                    if let Some(&index) = positions.get(&key) {
                        entries[index].1 = value;
                    } else {
                        positions.insert(key.clone(), entries.len());
                        entries.push((key, value));
                    }
                }
                Ok(ResourceResult { entries })
            }
        }

        deserializer.deserialize_map(Object)
    }
}

impl ResourceResult {
    pub(super) fn decode(raw: &RawValue) -> serde_json::Result<Self> {
        serde_json::from_str(raw.get())
    }

    fn member(&self, key: &str) -> Option<&WireValue> {
        self.entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    pub(super) fn cursor(&self) -> Option<&str> {
        match self.member("nextCursor")? {
            WireValue::Atom(value) => value.as_str(),
            _ => None,
        }
    }

    pub(super) fn ttl_ms(&self) -> f64 {
        match self.member("ttlMs") {
            Some(WireValue::Atom(value)) => {
                value.as_f64().unwrap_or_default().clamp(0.0, 86_400_000.0)
            }
            _ => 0.0,
        }
    }

    pub(super) fn clear_cursor(&mut self) {
        self.entries.retain(|(key, _)| key != "nextCursor");
    }

    pub(super) fn same_items(&self, other: &Self, key: &str) -> serde_json::Result<bool> {
        let shape = match key {
            "resourceTemplates" => Shape::Template,
            _ => Shape::Resource,
        };
        let items = |value: Option<&WireValue>| {
            value.map_or_else(
                || Ok(String::new()),
                |value| serde_json::to_string(&ValueJson(value, shape, false)),
            )
        };
        Ok(items(self.member(key))? == items(other.member(key))?)
    }

    pub(super) fn append_items(&mut self, other: &mut Self, key: &str) {
        fn items<'a>(result: &'a mut ResourceResult, key: &str) -> Option<&'a mut Vec<WireValue>> {
            result.entries.iter_mut().find_map(|(name, value)| {
                if name == key
                    && let WireValue::Array(items) = value
                {
                    Some(items)
                } else {
                    None
                }
            })
        }
        // Both results were validated by the typed protocol decoder for this list method.
        if let Some(target) = items(self, key)
            && let Some(other) = items(other, key)
        {
            target.append(other);
        }
    }

    pub(super) fn render(&self) -> serde_json::Result<String> {
        serde_json::to_string(&ObjectJson(self, Shape::Result, true))
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Result,
    Resource,
    Template,
    Contents,
    Annotation,
    Icon,
    Other,
}

struct ObjectJson<'a>(&'a ResourceResult, Shape, bool);

impl Serialize for ObjectJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let order: &[&str] = match self.1 {
            Shape::Result => &[
                "_meta",
                "nextCursor",
                "resources",
                "resourceTemplates",
                "contents",
            ],
            Shape::Resource => &[
                "name",
                "title",
                "icons",
                "uri",
                "description",
                "mimeType",
                "size",
                "annotations",
                "_meta",
            ],
            Shape::Template => &[
                "name",
                "title",
                "icons",
                "uriTemplate",
                "description",
                "mimeType",
                "annotations",
                "_meta",
            ],
            Shape::Contents => &["uri", "mimeType", "_meta", "text", "blob"],
            Shape::Annotation => &["audience", "priority", "lastModified"],
            Shape::Icon => &["src", "mimeType", "sizes", "theme"],
            Shape::Other => &[],
        };
        let mut output = serializer.serialize_map(None)?;
        let mut write = |key: &str, value: &WireValue| {
            if self.2
                && key == "blob"
                && let WireValue::Atom(Value::String(blob)) = value
            {
                let text = format!(
                    "[binary resource: {} base64 characters; available to programmatic callers]",
                    blob.encode_utf16().count()
                );
                return output.serialize_entry(key, &text);
            }
            let shape = match (self.1, key) {
                (Shape::Result, "resources") => Shape::Resource,
                (Shape::Result, "resourceTemplates") => Shape::Template,
                (Shape::Result, "contents") => Shape::Contents,
                (Shape::Resource | Shape::Template, "icons") => Shape::Icon,
                (Shape::Resource | Shape::Template, "annotations") => Shape::Annotation,
                _ => Shape::Other,
            };
            output.serialize_entry(key, &ValueJson(value, shape, self.2))
        };
        if matches!(self.1, Shape::Result | Shape::Other) {
            let mut indexes = self
                .0
                .entries
                .iter()
                .filter_map(|(key, value)| array_index(key).map(|index| (index, key, value)))
                .collect::<Vec<_>>();
            indexes.sort_unstable_by_key(|(index, _, _)| *index);
            for &(_, key, value) in &indexes {
                write(key, value)?;
            }
            for &key in order {
                if let Some(value) = self.0.member(key) {
                    write(key, value)?;
                }
            }
            for (key, value) in self
                .0
                .entries
                .iter()
                .filter(|(key, _)| !order.contains(&key.as_str()) && array_index(key).is_none())
            {
                write(key, value)?;
            }
        } else {
            for &key in order {
                if let Some(value) = self.0.member(key) {
                    write(key, value)?;
                }
            }
        }
        output.end()
    }
}

fn array_index(key: &str) -> Option<u32> {
    if key.len() > 10 || key.starts_with('+') || key.len() > 1 && key.starts_with('0') {
        return None;
    }
    key.parse::<u32>().ok().filter(|value| *value != u32::MAX)
}

struct ValueJson<'a>(&'a WireValue, Shape, bool);

impl Serialize for ValueJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            WireValue::Object(object) => ObjectJson(object, self.1, self.2).serialize(serializer),
            WireValue::Array(items) => {
                let mut output = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    output.serialize_element(&ValueJson(item, self.1, self.2))?;
                }
                output.end()
            }
            WireValue::Atom(value) => value.serialize(serializer),
        }
    }
}
