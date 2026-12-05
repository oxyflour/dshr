use gpui::{Context, ParentElement};
use rok_ui::prelude::{Button, IconName};
use serde_json::Value;

use super::{
    Conversation, TurnScope,
    background_turns::{TurnStatus, sidebar_status_dot},
};
use crate::{compatibility_host::PluginsPage, file_preview::SidebarItem};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SubagentEntry {
    pub(super) id: String,
    name: Option<String>,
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
            sidebar_mode: mode,
        })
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
    pub(super) fn subagent_catalog_button(&self, cx: &Context<Self>) -> Option<Button> {
        let children = self.messages.subagents();
        let count = children.len();
        if count == 0 && !self.messages.has_team_board() {
            return None;
        }
        let scope = self.selected_scope()?;
        let running = self.child_turns.running_count(
            &scope.0,
            &scope.1,
            children
                .iter()
                .filter(|child| child.sidebar_mode.is_some())
                .map(|child| child.id.as_str()),
        );
        let label = if count == 0 {
            "任务板".to_owned()
        } else {
            format!("{count} 个子智能体")
        };
        let mut button = Button::new("session-subagent-catalog")
            .icon(IconName::User)
            .label(label)
            .disabled(!self.can_open_session_plugins())
            .small()
            .ghost()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_workspace_sidebar(
                    &scope,
                    SidebarItem::SubagentCatalog { open: true },
                    PluginsPage::Session,
                    cx,
                );
            }));
        if running > 0 {
            button = button
                .child(sidebar_status_dot(Some(TurnStatus::Running), cx))
                .tooltip(format!("{running} 个子智能体，正在运行"));
        } else {
            button = button.tooltip(if count == 0 {
                "共享任务"
            } else {
                "子智能体会话"
            });
        }
        Some(button)
    }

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
                mode,
            },
            PluginsPage::Session,
            cx,
        );
    }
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
