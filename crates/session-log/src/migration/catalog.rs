use std::collections::HashMap;
use std::io;

use serde_json::{Value, json};

use crate::{invalid, number};

use super::unsupported;

/// Known identity and own-descriptor evidence from a direct child log.
pub struct ChildCatalogEvidence {
    id: String,
    created_at: u64,
    descriptor_count: usize,
    descriptor: Option<Value>,
}

impl ChildCatalogEvidence {
    pub fn new(
        id: String,
        created_at: u64,
        descriptor_count: usize,
        descriptor: Option<Value>,
    ) -> Self {
        Self {
            id,
            created_at,
            descriptor_count,
            descriptor,
        }
    }

    #[cfg(windows)]
    pub(super) fn from_log(log: &crate::SessionLog) -> io::Result<Self> {
        let cut = super::inherited_cut(log.header(), log.events())?;
        let mut own = log.events()[cut..]
            .iter()
            .filter(|event| event["type"] == "subagent/descriptor");
        let descriptor = own.next().map(|event| event["data"].clone());
        Ok(Self::new(
            log.header()["id"]
                .as_str()
                .expect("validated id")
                .to_owned(),
            number(log.header(), "createdAt").expect("validated creation time"),
            own.count() + usize::from(descriptor.is_some()),
            descriptor,
        ))
    }

    fn fact(&self) -> io::Result<Option<Value>> {
        let Some(descriptor) = &self.descriptor else {
            return Ok(None);
        };
        let Some(version @ 1..=3) = number(descriptor, "version") else {
            return Ok(None);
        };
        if self.descriptor_count != 1 {
            return Ok(None);
        }
        let mode = if version == 1 {
            "continuable"
        } else {
            descriptor["mode"].as_str().unwrap_or("")
        };
        if !descriptor["provider"].is_string() || !matches!(mode, "continuable" | "one-shot") {
            return Err(unsupported(format!(
                "child {:?} has an invalid subagent descriptor",
                self.id
            )));
        }
        let mut fact = json!({"version": 0, "childId": self.id, "childCreatedAt": self.created_at, "mode": mode});
        if let Some(label) = descriptor.get("label") {
            fact["label"] = label.clone();
        }
        validate(&fact)?;
        Ok(Some(fact))
    }
}

pub(super) fn complete(
    header: &Value,
    events: &mut Vec<Value>,
    cut: usize,
    children: &[ChildCatalogEvidence],
) -> io::Result<()> {
    let mut existing = HashMap::new();
    for event in &events[cut..] {
        if event["type"] != "subagent/catalog" {
            continue;
        }
        let fact = &event["data"];
        let id = validate(fact)?;
        if existing.insert(id.to_owned(), fact.clone()).is_some() {
            return Err(unsupported(format!("duplicate catalog child {id:?}")));
        }
    }
    let time = events.last().map_or_else(
        || header["createdAt"].clone(),
        |event| event["time"].clone(),
    );
    let mut ordered: Vec<_> = children.iter().collect();
    ordered.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.encode_utf16().cmp(right.id.encode_utf16()))
    });
    for child in ordered {
        let fact = child.fact()?;
        if let Some(current) = existing.get(&child.id) {
            if number(current, "childCreatedAt") != Some(child.created_at)
                || fact.as_ref().is_some_and(|fact| {
                    ["mode", "label"]
                        .iter()
                        .any(|key| current.get(key) != fact.get(key))
                })
            {
                return Err(unsupported(format!(
                    "child {:?} conflicts with its parent catalog",
                    child.id
                )));
            }
            continue;
        }
        let fact = fact.unwrap_or_else(|| json!({
            "version": 1, "childId": child.id, "childCreatedAt": child.created_at, "mode": "unknown",
        }));
        validate(&fact)?;
        existing.insert(child.id.clone(), fact.clone());
        events.push(
            json!({"type": "subagent/catalog", "seq": events.len(), "time": time, "data": fact}),
        );
    }
    Ok(())
}

pub(super) fn validate(fact: &Value) -> io::Result<&str> {
    let Some(id) = fact["childId"].as_str() else {
        return Err(invalid("catalog fact lacks its child id"));
    };
    let mode = fact["mode"].as_str().unwrap_or("");
    let version = number(fact, "version");
    if !matches!(version, Some(0..=2))
        || !matches!(mode, "continuable" | "one-shot" | "external" | "unknown")
        || (version == Some(2)) != (mode == "external")
        || (version == Some(0) && mode == "unknown")
        || (mode == "continuable" && !fact["label"].is_string())
        || fact.get("label").is_some_and(|label| !label.is_string())
        || number(fact, "childCreatedAt").is_none()
    {
        return Err(invalid("invalid versioned subagent catalog fact"));
    }
    Ok(id)
}
