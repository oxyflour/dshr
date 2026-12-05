use std::{collections::HashSet, io, sync::Arc};

use dshr_session_log::SessionLog;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::subagent_cli::{
    DesktopRelay, DesktopSubagentTree, INTERRUPT_TOOL, SEND_TOOL, Subagents,
};
use crate::subagent_delivery::ChildInbox;
use crate::team_cli::{wait_for_input, wait_window};
use crate::{
    Cancellation, InteractiveDelegation, InteractiveInput, Session, ToolCall, ToolDefinition,
    ToolReply,
};

#[derive(Clone, Copy)]
pub(crate) enum ControlTool {
    List,
    Wait,
    Send,
    Interrupt,
}

#[derive(Clone, Copy)]
pub(crate) struct InteractiveControl<'a> {
    pub(crate) children: &'a Subagents,
    pub(crate) desktop: &'a InteractiveDelegation,
    pub(crate) input: Option<&'a InteractiveInput>,
    pub(crate) inbox: Option<&'a ChildInbox>,
    pub(crate) tree: Option<&'a DesktopSubagentTree>,
}

impl ControlTool {
    pub(crate) const ALL: [Self; 4] = [Self::List, Self::Wait, Self::Send, Self::Interrupt];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::List => "list_agents",
            Self::Wait => "wait_agent",
            Self::Send => SEND_TOOL,
            Self::Interrupt => INTERRUPT_TOOL,
        }
    }

    pub(crate) fn enabled(self, desktop: &InteractiveDelegation) -> bool {
        desktop.tools.control && (!matches!(self, Self::Interrupt) || desktop.tools.interrupt)
    }

    pub(crate) fn definition(self) -> ToolDefinition {
        let (description, properties, required) = match self {
            Self::List => (
                "List your subagent tree, including lead and reachable continuable descendants, with names and current turn activity.",
                json!({}),
                json!([]),
            ),
            Self::Wait => (
                "Wait for new input at your next step, including agent messages, completion notices, and user steering. Pending input is delivered after this call.",
                json!({"timeout_ms":{"type":"integer","description":"Wait in milliseconds, from 10000 through 3600000. Defaults to 30000."}}),
                json!([]),
            ),
            Self::Send => (
                "Send a message to another agent in your subagent tree. Running agents receive it at their next step, and an idle child starts a turn. Returns delivery confirmation.",
                json!({"agent":{"type":"string","description":"Agent name or path from list_agents."},"message":{"type":"string","description":"The message to deliver."}}),
                json!(["agent", "message"]),
            ),
            Self::Interrupt => (
                "Ask a descendant to stop its current work and return without waiting for it to settle.",
                json!({"agent":{"type":"string","description":"Name or path of your descendant."}}),
                json!(["agent"]),
            ),
        };
        ToolDefinition {
            name: self.name().into(),
            description: description.into(),
            input_schema: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
        }
    }

    pub(crate) fn execute(
        self,
        parent: &mut Session,
        call: &ToolCall,
        signal: &Cancellation,
        runtime: &InteractiveControl<'_>,
    ) -> io::Result<ToolReply> {
        Ok(match self.invoke(parent, call, signal, runtime)? {
            Ok(value) => {
                let text = match self {
                    Self::Wait => value.to_string(),
                    Self::List => value
                        .as_array()
                        .expect("agent rows")
                        .iter()
                        .map(|row| {
                            let mut line = format!(
                                "{} [{}]",
                                row["name"].as_str().unwrap(),
                                row["status"].as_str().unwrap()
                            );
                            if let Some(description) = row["description"].as_str() {
                                line.push_str(" — ");
                                line.push_str(description);
                            }
                            line
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Self::Send | Self::Interrupt => {
                        let (agent, _) = self.target(call).expect("validated agent name");
                        if matches!(self, Self::Send) {
                            format!("message delivered to agent {agent}")
                        } else {
                            format!("interrupt requested for agent {agent}")
                        }
                    }
                };
                ToolReply::text(text, None)
            }
            Err(error) => error,
        })
    }

    pub(crate) fn invoke(
        self,
        parent: &mut Session,
        call: &ToolCall,
        signal: &Cancellation,
        runtime: &InteractiveControl<'_>,
    ) -> io::Result<Result<Value, ToolReply>> {
        signal.check()?;
        let InteractiveControl {
            children,
            desktop,
            input,
            inbox,
            tree,
        } = *runtime;
        let is_child = parent.header()["origin"] == "subagent";
        let root = if is_child {
            let Some(root) = delegated_root(parent, signal)?
                .filter(|root| tree.is_some_and(|tree| root.header()["id"] == tree.root))
            else {
                return Ok(Err(failure(
                    "UNAUTHORIZED",
                    "the caller has no active subagent tree root",
                )));
            };
            Some(root)
        } else {
            None
        };
        if matches!(self, Self::Wait) {
            let Some(timeout) = wait_window(call) else {
                return Ok(Err(invalid_wait()));
            };
            let pending = wait_for_input(
                parent,
                (!is_child).then_some(children),
                input,
                inbox,
                signal,
                timeout,
            )?;
            return Ok(Ok(json!({"timedOut":pending.is_empty()})));
        }
        if matches!(self, Self::List) {
            if serde_json::from_str::<Value>(&call.arguments)
                .ok()
                .and_then(|value| value.as_object().map(|args| args.is_empty()))
                != Some(true)
            {
                return Ok(Err(ToolReply::failure(
                    "list_agents takes no arguments".into(),
                    "ToolArgsError",
                    "INVALID_ARGS",
                )));
            }
            let running: HashSet<_> = children.running_continuable_ids()?.into_iter().collect();
            let mut rows =
                vec![json!({"name":"lead", "status":"running", "description":"root agent"})];
            for child in descendants(parent, root.as_deref(), signal)? {
                if let Some(problem) = child.problem {
                    rows.push(json!({"name":child.address(), "status":problem}));
                } else if child.mode == "continuable" {
                    let active =
                        running.contains(&child.id) || (desktop.active_child)(&child.id).is_some();
                    let status = if active { "running" } else { "inactive" };
                    let mut row = json!({"name":child.address(), "status":status});
                    if let Some(label) = child.label {
                        row["description"] = json!(label);
                    }
                    rows.push(row);
                }
            }
            return Ok(Ok(Value::Array(rows)));
        }
        let Some((agent, message)) = self.target(call) else {
            return Ok(Err(ToolReply::failure(
                "provide an agent name and, for send_message, a message".into(),
                "ToolArgsError",
                "INVALID_ARGS",
            )));
        };
        let root_id = root.as_ref().map_or(parent.id(), |root| {
            root.header()["id"].as_str().expect("committed root id")
        });
        let root_target = agent == "lead" || agent == root_id;
        if agent == parent.id() || (root_target && (!is_child || message.is_none())) {
            return Ok(Err(failure(
                "UNAUTHORIZED",
                "control requires another eligible agent in the same subagent tree",
            )));
        }
        let members = descendants(
            parent,
            root.as_deref().filter(|_| message.is_some()),
            signal,
        )?;
        let target = members
            .iter()
            .find(|child| child.path.as_deref() == Some(&agent))
            .or_else(|| {
                (!agent.contains('/'))
                    .then(|| members.iter().find(|child| child.id == agent))
                    .flatten()
            });
        if target.is_some_and(|target| target.id == parent.id()) {
            return Ok(Err(failure(
                "UNAUTHORIZED",
                "send_message requires another agent",
            )));
        }
        if target.is_none() && !root_target {
            let code = if agent.contains('/') {
                "AGENT_NAME_NOT_FOUND"
            } else {
                "UNAUTHORIZED"
            };
            return Ok(Err(failure(
                code,
                "agent was not found in this subagent tree; use list_agents to see the names",
            )));
        }
        if target.is_some_and(|target| {
            target.problem.is_some()
                || target.mode == "external"
                || (message.is_some() && target.mode != "continuable")
        }) {
            return Ok(Err(failure(
                "NOT_RESUMABLE",
                "the addressed subagent is unavailable for this operation",
            )));
        }
        if let Some(message) = message {
            let destination = target
                .map_or(root_id, |target| target.id.as_str())
                .to_owned();
            let name = target.map_or("lead", Member::address);
            let result = if let Some(tree) = tree {
                let sender_name = if is_child {
                    members
                        .iter()
                        .find(|member| member.id == parent.id() && member.problem.is_none())
                        .map(Member::address)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "caller is absent from its root catalog",
                            )
                        })?
                } else {
                    "lead"
                };
                children.send_tree_message(
                    parent,
                    &message,
                    signal,
                    DesktopRelay {
                        tree,
                        desktop,
                        input,
                        inbox,
                        sender_name,
                        target: &destination,
                        target_name: name,
                    },
                )
            } else {
                children.send_interactive_message(
                    parent,
                    &destination,
                    name,
                    &message,
                    signal,
                    desktop,
                )
            };
            return match result {
                Ok(message_id) => {
                    if parent.header()["parentSession"] == destination {
                        parent.omit_subagent_closing_text = true;
                    }
                    Ok(Ok(json!({"messageId":message_id})))
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
                Err(error) => {
                    let code = match error.kind() {
                        io::ErrorKind::PermissionDenied => "UNAUTHORIZED",
                        io::ErrorKind::Unsupported | io::ErrorKind::NotFound => "NOT_RESUMABLE",
                        io::ErrorKind::WouldBlock => "ACTIVATION_LIMIT_REACHED",
                        io::ErrorKind::TimedOut => "DELIVERY_TIMEOUT",
                        _ => "DELIVERY_UNCONFIRMED",
                    };
                    Ok(Err(failure(code, &error.to_string())))
                }
            };
        }
        let target = target.expect("non-root interrupt target");
        children.interrupt(&target.id)?;
        if let Some(active) = (desktop.active_child)(&target.id) {
            active.cancellation.cancel();
        }
        Ok(Ok(json!({"accepted":true})))
    }

    fn target(self, call: &ToolCall) -> Option<(String, Option<String>)> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Send {
            agent: String,
            message: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Interrupt {
            agent: String,
        }
        match self {
            Self::Send => serde_json::from_str::<Send>(&call.arguments)
                .ok()
                .map(|args| (args.agent, Some(args.message))),
            Self::Interrupt => serde_json::from_str::<Interrupt>(&call.arguments)
                .ok()
                .map(|args| (args.agent, None)),
            _ => None,
        }
        .filter(|(agent, _)| !agent.trim().is_empty())
    }
}

pub(crate) fn invalid_wait() -> ToolReply {
    ToolReply::failure(
        "timeout_ms must be an integer from 10000 through 3600000".into(),
        "AgentWaitError",
        "WAIT_INVALID_TIMEOUT",
    )
}

fn failure(code: &str, text: &str) -> ToolReply {
    ToolReply::failure(text.into(), "SubagentError", code)
}

struct Member {
    id: String,
    parent: String,
    path: Option<String>,
    mode: String,
    label: Option<String>,
    created_at: u64,
    problem: Option<&'static str>,
}

impl Member {
    fn address(&self) -> &str {
        self.path.as_deref().unwrap_or(&self.id)
    }

    fn matches(&self, header: &Value) -> bool {
        header["id"] == self.id
            && header["origin"] == "subagent"
            && header["parentSession"] == self.parent
            && header["createdAt"] == self.created_at
    }

    fn is_local(&self) -> bool {
        matches!(self.mode.as_str(), "continuable" | "one-shot")
    }
}

/// Find the workspace root proven by committed catalog entries for this live caller.
pub(crate) fn delegated_root(
    session: &Session,
    signal: &Cancellation,
) -> io::Result<Option<Arc<SessionLog>>> {
    let mut ancestor: Option<Arc<SessionLog>> = None;
    let mut seen = HashSet::from([session.id().to_owned()]);
    loop {
        let header = ancestor
            .as_ref()
            .map_or_else(|| session.header(), |log| log.header());
        if header["origin"] != "subagent" {
            return Ok(ancestor);
        }
        signal.check()?;
        let Some(parent_id) = header["parentSession"].as_str() else {
            return Ok(None);
        };
        if !seen.insert(parent_id.to_owned()) {
            return Ok(None);
        }
        let Ok(parent) = session.read_workspace_session(parent_id) else {
            return Ok(None);
        };
        let Ok(cut) = parent.inherited_event_count() else {
            return Ok(None);
        };
        if !catalog(parent_id, None, &parent.events()[cut..])
            .any(|member| member.is_local() && member.matches(header))
        {
            return Ok(None);
        }
        ancestor = Some(parent);
    }
}

/// Inspect the other committed members of a catalog tree, omitting inherited events.
pub(crate) fn any_related_session(
    caller: &Session,
    root: Option<&SessionLog>,
    signal: &Cancellation,
    matches: impl Fn(&[Value], usize) -> bool,
) -> io::Result<bool> {
    let (root_id, local) = if let Some(root) = root {
        let cut = root.inherited_event_count()?;
        if matches(root.events(), cut) {
            return Ok(true);
        }
        (
            root.header()["id"].as_str().expect("validated root id"),
            &root.events()[cut..],
        )
    } else if caller.header()["origin"] == "subagent" {
        return Ok(false);
    } else {
        (caller.id(), caller.local_events())
    };
    let mut seen = HashSet::from([root_id.to_owned()]);
    let mut stack: Vec<_> = catalog(root_id, None, local).collect();
    while let Some(member) = stack.pop() {
        signal.check()?;
        if !member.is_local() || !seen.insert(member.id.clone()) {
            continue;
        }
        if member.id == caller.id() && member.matches(caller.header()) {
            stack.extend(catalog(&member.id, None, caller.local_events()));
        } else if let Ok(log) = caller.read_workspace_session(&member.id)
            && member.matches(log.header())
            && let Ok(cut) = log.inherited_event_count()
        {
            if matches(log.events(), cut) {
                return Ok(true);
            }
            stack.extend(catalog(&member.id, None, &log.events()[cut..]));
        }
    }
    Ok(false)
}

fn descendants(
    parent: &Session,
    root: Option<&SessionLog>,
    signal: &Cancellation,
) -> io::Result<Vec<Member>> {
    let (id, events) = if let Some(root) = root {
        (
            root.header()["id"].as_str().expect("committed root id"),
            &root.events()[root.inherited_event_count()?..],
        )
    } else {
        (parent.id(), parent.local_events())
    };
    let mut seen = HashSet::from([id.to_owned()]);
    let mut stack: Vec<_> = catalog(id, Some(""), events).rev().collect();
    let mut result = Vec::new();
    while let Some(mut member) = stack.pop() {
        signal.check()?;
        if !seen.insert(member.id.clone()) {
            continue;
        }
        if member.mode != "external" {
            match parent.read_workspace_session(&member.id) {
                Ok(log) if member.matches(log.header()) => {
                    match log.inherited_event_count() {
                        Ok(cut) => stack.extend(
                            catalog(&member.id, member.path.as_deref(), &log.events()[cut..]).rev(),
                        ),
                        Err(_) => member.problem = Some("corrupt"),
                    }
                    if member.mode == "unknown" && member.problem.is_none() {
                        member.problem = Some("unsupported");
                    }
                }
                Ok(_) => member.problem = Some("corrupt"),
                Err(error) => {
                    member.problem = Some(match error.kind() {
                        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => "corrupt",
                        io::ErrorKind::Unsupported => "unsupported",
                        _ => "unavailable",
                    })
                }
            }
        }
        result.push(member);
    }
    Ok(result)
}

fn catalog<'a>(
    parent: &'a str,
    path: Option<&'a str>,
    events: &'a [Value],
) -> impl DoubleEndedIterator<Item = Member> + 'a {
    events.iter().filter_map(move |event| {
        if event["type"] != "subagent/catalog" {
            return None;
        }
        let fact = &event["data"];
        let mode = fact["mode"].as_str()?;
        let name = fact["name"].as_str().filter(|name| valid_name(name));
        match (fact["version"].as_u64()?, mode) {
            (0 | 1, "one-shot" | "continuable") | (1, "unknown") | (2, "external") => (),
            (3, "continuable" | "external") if name.is_some() => (),
            _ => return None,
        }
        let path = path.zip(name).map(|(prefix, name)| {
            if prefix.is_empty() {
                name.into()
            } else {
                format!("{prefix}/{name}")
            }
        });
        Some(Member {
            id: fact["childId"].as_str()?.into(),
            parent: parent.into(),
            path,
            mode: mode.into(),
            label: fact["label"].as_str().map(str::to_owned),
            created_at: fact["childCreatedAt"].as_u64()?,
            problem: None,
        })
    })
}

fn valid_name(name: &str) -> bool {
    name != "lead"
        && name.len() <= 32
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}
