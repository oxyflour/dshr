use dshr_agent_core::{Cancellation, InteractiveSessions, SessionTitle, child_catalog_hint};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
};

use gpui::Context;
#[cfg(test)]
use reqwest::header;
use serde_json::{Value, json};
#[cfg(test)]
use url::Url;

use super::{Conversation, TurnScope};
use crate::{compatibility_host::PluginsPage, file_preview::SidebarItem};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SubagentEntry {
    pub(super) id: String,
    name: Option<String>,
    label: Option<String>,
    created_at: u64,
    pub(super) sidebar_mode: Option<&'static str>,
}

impl SubagentEntry {
    pub(super) fn recorded(data: &Value) -> Option<Self> {
        let version = data["version"].as_u64()?;
        let name = data["name"].as_str().filter(|name| !name.trim().is_empty());
        let mode = match (version, data["mode"].as_str()?) {
            (0 | 1, "one-shot") => Some("one-shot"),
            (0 | 1, "continuable") => Some("continuable"),
            (3, "continuable") if name.is_some() => Some("continuable"),
            (1, "unknown") => Some("unknown"),
            (2, "external") => None,
            (3, "external") if name.is_some() => None,
            _ => return None,
        };
        Some(Self {
            id: data["childId"]
                .as_str()
                .filter(|id| !id.trim().is_empty())?
                .into(),
            name: name.map(str::to_owned),
            label: data["label"].as_str().map(str::to_owned),
            created_at: data["childCreatedAt"].as_u64().unwrap_or_default(),
            sidebar_mode: mode,
        })
    }

    pub(super) fn catalog_row(&self) -> Value {
        json!({"id":self.id, "name":self.name, "label":self.label,
            "createdAt":self.created_at, "mode":self.sidebar_mode.unwrap_or("external")})
    }
}

#[derive(Clone)]
pub(super) struct SubagentActivation {
    pub(super) name: Option<String>,
    pub(super) id: Option<String>,
    pub(super) job_id: Option<String>,
}

impl SubagentActivation {
    pub(super) fn recorded(data: &Value, message: &Value) -> Option<Self> {
        let nonempty = |value: &Value, key: &str| {
            value[key]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)
        };
        if let Some(meta) = data.get("meta") {
            if meta["kind"] != "activation" {
                return None;
            }
            let name = nonempty(meta, "name");
            let id = nonempty(meta, "subagentId");
            if (meta.get("name").is_some() && name.is_none())
                || (meta.get("subagentId").is_some() && id.is_none())
            {
                return None;
            }
            return (name.is_some() || id.is_some()).then_some(Self {
                name,
                id,
                job_id: None,
            });
        }
        let [content] = message["content"].as_array()?.as_slice() else {
            return None;
        };
        if content["type"] != "text" {
            return None;
        }
        let text = content["text"].as_str()?;
        let identifier = |prefix| {
            text.strip_prefix(prefix)
                .filter(|id| !id.is_empty() && !id.chars().any(char::is_whitespace))
                .map(str::to_owned)
        };
        let id = identifier("started subagent ");
        let job_id = identifier("started background subagent job ");
        (id.is_some() || job_id.is_some()).then_some(Self {
            name: None,
            id,
            job_id,
        })
    }

    pub(super) fn child<'a>(&self, catalog: &'a [SubagentEntry]) -> Option<&'a SubagentEntry> {
        if self.job_id.is_some() {
            return None;
        }
        let mut matches = catalog.iter().filter(|child| {
            child.sidebar_mode.is_some()
                && self.id.as_ref().is_none_or(|id| child.id == *id)
                && self
                    .name
                    .as_ref()
                    .is_none_or(|name| child.name.as_ref() == Some(name))
        });
        let child = matches.next()?;
        matches.next().is_none().then_some(child)
    }
}

pub(super) fn tool_label(name: &str) -> Option<&'static str> {
    match name {
        "subagent" => Some("创建子智能体"),
        "subagent_fork" => Some("派生子智能体"),
        _ => None,
    }
}

impl Conversation {
    pub(super) fn open_subagent_sidebar(
        &mut self,
        scope: &TurnScope,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = self
            .messages
            .subagents()
            .iter()
            .find(|child| child.id == id)
            .and_then(|child| child.sidebar_mode)
        else {
            return;
        };
        self.open_workspace_sidebar(
            scope,
            SidebarItem::Subagent {
                child_session_id: id.into(),
                parent_session_id: None,
                open_in_conversation: false,
                mode,
            },
            PluginsPage::Session,
            cx,
        );
    }
}

/// Project only the catalog and titles consumed by the embedded panel.
/// The live team board and running flags come from Conversation.
pub(crate) fn catalog_projections(
    store: &InteractiveSessions,
    workspace: &Path,
    root: &str,
    cancel: &Cancellation,
) -> io::Result<Value> {
    cancel.check()?;
    // Release each potentially large transcript before reading the next one.
    let project = |log: &dshr_session_log::SessionLog| -> io::Result<_> {
        let own = &log.events()[log.inherited_event_count()?..];
        let mut seen = HashSet::new();
        let rows = own
            .iter()
            .filter(|event| event["type"] == "subagent/catalog")
            .filter_map(|event| SubagentEntry::recorded(&event["data"]))
            .filter(|child| seen.insert(child.id.clone()))
            .map(|entry| {
                let mut row = entry.catalog_row();
                row.as_object_mut()
                    .unwrap()
                    .retain(|_, value| !value.is_null());
                row
            })
            .collect::<Vec<_>>();
        let title = log.events().iter().rev().find_map(SessionTitle::from_event);
        Ok((rows, seen, title))
    };
    let mut catalogs = HashMap::new();
    catalogs.insert(
        root.to_owned(),
        project(store.committed_log(workspace, root)?.as_ref())?,
    );
    let mut hints: HashMap<String, Vec<Value>> = HashMap::new();
    for entry in store.compatibility_children(workspace, root)? {
        cancel.check()?;
        let Some(parent) = entry.header["parentSession"]
            .as_str()
            .filter(|id| catalogs.contains_key(*id))
        else {
            continue;
        };
        let Some(child) = store.compatibility_child_log(workspace, &entry.header)? else {
            continue;
        };
        let hint = child_catalog_hint(&child)?;
        let id = hint["id"]
            .as_str()
            .ok_or_else(|| io::Error::other("子会话缺少标识。"))?;
        catalogs.insert(id.to_owned(), project(&child)?);
        hints.entry(parent.into()).or_default().push(hint);
    }
    let mut projections = serde_json::Map::new();
    for (id, (mut catalog, seen, title)) in catalogs {
        cancel.check()?;
        if let Some(mut missing) = hints.remove(&id) {
            missing.retain(|row| {
                row["id"]
                    .as_str()
                    .is_some_and(|child| !seen.contains(child))
            });
            missing.sort_by(|a, b| {
                a["createdAt"]
                    .as_u64()
                    .cmp(&b["createdAt"].as_u64())
                    .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
            });
            catalog.extend(missing);
        }
        let mut values = json!({"subagentCatalog":catalog});
        if let Some(title) = title {
            values["title"] = json!(title.title);
        }
        projections.insert(id, json!({"values":values}));
    }
    Ok(Value::Object(projections))
}

#[cfg(test)]
pub(crate) async fn read_subagent_projections(url: &Url, root: &str) -> io::Result<Value> {
    let (client, cookie) = super::session_export::authenticated_host(url).await?;
    let address = url
        .join("/api/session/projections")
        .map_err(io::Error::other)?;
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    let mut projections = serde_json::Map::new();
    while let Some(session_id) = pending.pop() {
        if !visited.insert(session_id.clone()) {
            continue;
        }
        let response: Value = client.post(address.clone())
            .header(header::ORIGIN, url.origin().ascii_serialization())
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({"type":"client-request", "method":"session/projections", "rpcId":"gpui-subagents",
                "payload":{"args":{"request":{"sessionId":session_id}}}}).to_string())
            .send().await.map_err(io::Error::other)?
            .error_for_status().map_err(io::Error::other)?
            .json().await.map_err(io::Error::other)?;
        let result = &response["result"];
        if result["ok"] != true {
            if session_id == root {
                return Err(io::Error::other("无法读取子智能体目录。"));
            }
            continue;
        }
        let snapshot = &result["value"];
        if !snapshot.is_object() {
            continue;
        }
        if let Some(children) = snapshot["values"]["subagentCatalog"].as_array() {
            pending.extend(
                children
                    .iter()
                    .filter(|child| child["mode"] != "external")
                    .filter_map(|child| child["id"].as_str().map(str::to_owned)),
            );
        }
        projections.insert(session_id, snapshot.clone());
    }
    Ok(Value::Object(projections))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_subagent_receipts_only_link_local_session_ids() {
        let entry = |id| {
            SubagentEntry::recorded(&json!({"version":1,"mode":"one-shot","childId":id})).unwrap()
        };
        let catalog = [entry("local"), entry("job")];
        let result = |text| json!({"content":[{"type":"text","text":text}]});
        let message = result("started subagent local");
        let legacy = SubagentActivation::recorded(&json!({}), &message).unwrap();
        assert_eq!(
            legacy.child(&catalog).map(|child| child.id.as_str()),
            Some("local")
        );
        let background = SubagentActivation::recorded(
            &json!({}),
            &result("started background subagent job job"),
        )
        .unwrap();
        assert_eq!(background.job_id.as_deref(), Some("job"));
        assert!(background.child(&catalog).is_none());
        assert!(
            SubagentActivation::recorded(
                &json!({"meta":{"kind":"activation","name":""}}),
                &message
            )
            .is_none()
        );
    }
}
