use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    mpsc::{self, Receiver, Sender},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dshr_agent_core::{
    Cancellation, Session, ToolCall, ToolDefinition, ToolReply, TurnBoundary, new_id,
};
use dshr_plugin_host::profile::ProfilePlan;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::subagent_delivery::{ChildInbox, Delivery};

pub(crate) const CHILD_GUIDANCE: &str = "You are a delegated subagent. Your permissions were fixed at startup. Operations requiring approval are rejected automatically. Include your result and relevant evidence in your final answer so your parent can use it.";
pub(crate) const SPAWN_TOOL: &str = "subagent";
pub(crate) const FORK_TOOL: &str = "subagent_fork";
pub(crate) const SEND_TOOL: &str = "send_message";
pub(crate) const INTERRUPT_TOOL: &str = "interrupt_agent";

pub(crate) type ChildRunner = Arc<
    dyn Fn(&mut Session, &Cancellation, Option<String>, &ChildInbox) -> io::Result<()>
        + Send
        + Sync,
>;

pub(crate) struct Subagents {
    state: Mutex<State>,
    spawn_depth: u64,
    fork_depth: u64,
    max_active: usize,
    runner: Option<ChildRunner>,
}

struct State {
    active: BTreeMap<String, Child>,
    names: BTreeSet<String>,
    completed: Receiver<String>,
    reporter: Sender<String>,
}

struct Child {
    name: String,
    cancel: Cancellation,
    task: JoinHandle<Closing>,
    mailbox: Option<Sender<Delivery>>,
}

enum ChildStart {
    Prompt(String),
    Relay(Delivery),
}

struct Closing {
    reason: &'static str,
    text: Vec<Value>,
}

struct NotifyOnExit {
    id: String,
    reporter: Sender<String>,
}

impl Drop for NotifyOnExit {
    fn drop(&mut self) {
        let _ = self.reporter.send(std::mem::take(&mut self.id));
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    name: Option<String>,
    cwd: Option<String>,
    description: String,
    prompt: String,
}

impl Subagents {
    pub(crate) fn new(
        profile: Option<&ProfilePlan>,
        parent: &Session,
        spawn: bool,
        fork: bool,
        runner: Option<ChildRunner>,
    ) -> io::Result<Self> {
        let mut spawn_depth = 1;
        let mut fork_depth = 1;
        let mut max_active = 8;
        if let Some(profile) = profile {
            let service = profile.enabled_config("subagent", "@deepseek-ai/dsh-subagent")?;
            if !literal(service, &["maxDepth", "maxActiveSubagents"]) {
                return Err(invalid(
                    "use the original DSH runner for this subagent profile",
                ));
            }
            if spawn {
                spawn_depth = depth(profile, service, "spawn", "tool-subagent", SPAWN_TOOL)?;
            }
            if fork {
                fork_depth = depth(profile, service, "fork", "tool-subagent-fork", FORK_TOOL)?;
            }
            max_active = configured_max_active(service)?;
        }
        let names = parent
            .local_events()
            .iter()
            .filter_map(|event| match event["type"].as_str() {
                Some("subagent/catalog") => event["data"]["name"].as_str(),
                Some("tool/result") if event["data"]["meta"]["kind"] == "activation" => {
                    event["data"]["meta"]["name"].as_str()
                }
                _ => None,
            })
            .map(str::to_owned)
            .collect();
        let (reporter, completed) = mpsc::channel();
        Ok(Self {
            state: Mutex::new(State {
                active: BTreeMap::new(),
                names,
                reporter,
                completed,
            }),
            spawn_depth,
            fork_depth,
            max_active,
            runner,
        })
    }

    pub(crate) fn available_capacity(&self) -> io::Result<usize> {
        let state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?;
        Ok(self.max_active.saturating_sub(
            state
                .active
                .values()
                .filter(|child| !child.task.is_finished())
                .count(),
        ))
    }

    pub(crate) fn definition(name: &'static str, continuable: bool) -> ToolDefinition {
        let (description, prompt) = if name == FORK_TOOL {
            (
                "Delegate a task to a subagent that sees all settled turns of this conversation. It returns its result on completion. The current turn is excluded and the child does not accept follow-up messages.",
                "Task for the child. It already sees settled turns, so state what is new.",
            )
        } else {
            (
                "Delegate a self-contained task to a subagent that works in its own context. The tool returns a name as soon as the child is started. The runtime automatically delivers the child's result on completion. This backend does not accept follow-up messages.",
                "Complete self-contained task. The child does not share this conversation.",
            )
        };
        let description = if continuable {
            description.replace(" The current turn is excluded and the child does not accept follow-up messages.", " The current turn is excluded. Use send_message to continue the child session.")
                .replace("This backend does not accept follow-up messages.", "Use send_message to continue the child session.")
        } else {
            description.into()
        };
        ToolDefinition {
            name: name.into(),
            description,
            input_schema: json!({"type":"object","properties":{
                "cwd":{"type":"string","description":"Child working directory. Relative paths use your current directory."},
                "description":{"type":"string","description":"Short description of the delegated task for display."},
                "name":{"type":"string","description":"Optional short name unique among your children. Omit it to use agent-1, agent-2, and so on."},
                "prompt":{"type":"string","description":prompt},
            }, "required":["description","prompt"],"additionalProperties":false}),
        }
    }

    pub(crate) fn start(
        &self,
        parent: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
        composition: Option<&Value>,
        run: impl FnOnce(&mut Session, &Cancellation, String) -> io::Result<()> + Send + 'static,
    ) -> io::Result<ToolReply> {
        let args = match serde_json::from_str::<Arguments>(&call.arguments) {
            Ok(args) if !args.description.trim().is_empty() && !args.prompt.trim().is_empty() => {
                args
            }
            _ => {
                return Ok(ToolReply::failure(
                    "Error: subagent requires description and prompt strings".into(),
                    "ToolArgsError",
                    "INVALID_ARGS",
                ));
            }
        };
        cancellation.check()?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?;
        if state.active.len() >= self.max_active {
            return Ok(ToolReply::failure(
                format!(
                    "Error: subagent limit reached (active child limit: {})",
                    self.max_active
                ),
                "SubagentError",
                "ACTIVATION_LIMIT_REACHED",
            ));
        }
        let name = args.name.unwrap_or_else(|| {
            (1..)
                .map(|index| format!("agent-{index}"))
                .find(|name| !state.names.contains(name))
                .expect("finite allocated names")
        });
        if name == "lead"
            || name.len() > 32
            || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Ok(ToolReply::failure(
                "Error: invalid subagent name".into(),
                "ToolArgsError",
                "INVALID_ARGS",
            ));
        }
        if state.names.contains(&name) {
            return Ok(ToolReply::failure(
                format!("Error: subagent name {name:?} is already in use"),
                "SubagentError",
                "NAME_IN_USE",
            ));
        }
        let cwd = args.cwd.as_deref().map(Path::new);
        let fork = call.name == FORK_TOOL;
        let opened = if let Some(composition) = composition {
            parent.open_continuable(
                &args.description,
                cwd,
                if fork {
                    self.fork_depth
                } else {
                    self.spawn_depth
                },
                fork,
                composition,
            )
        } else if fork {
            parent.open_forked(&args.description, cwd, self.fork_depth)
        } else {
            parent.open_spawned(&args.description, cwd, self.spawn_depth)
        };
        let mut child = match opened {
            Ok(child) => child,
            Err(error) => {
                return Ok(ToolReply::failure(
                    format!("Error: {error}"),
                    "SubagentError",
                    "SUBAGENT_START_DENIED",
                ));
            }
        };
        let id = child.id().to_owned();
        if composition.is_some() {
            validate_composition(child.delegation_descriptor())?;
            parent.publish_continuable_child(&mut child, &name)?;
            state.names.insert(name.clone());
            self.launch_continuable(
                &mut state,
                child,
                &name,
                cancellation,
                ChildStart::Prompt(args.prompt),
            )?;
            return Ok(activation(&name));
        }
        let cancel = cancellation.child();
        let child_cancel = cancel.clone();
        let reporter = state.reporter.clone();
        let completion_id = id.clone();
        let task = thread::Builder::new()
            .name(format!("dshr-{name}"))
            .spawn(move || {
                let _notify = NotifyOnExit {
                    id: completion_id,
                    reporter,
                };
                let result = run(&mut child, &child_cancel, args.prompt);
                Closing::read(&child, 0, &child_cancel, result)
            })?;
        state.names.insert(name.clone());
        state.active.insert(
            id,
            Child {
                name: name.clone(),
                cancel,
                task,
                mailbox: None,
            },
        );
        Ok(activation(&name))
    }

    fn launch_continuable(
        &self,
        state: &mut State,
        mut child: Session,
        name: &str,
        signal: &Cancellation,
        start: ChildStart,
    ) -> io::Result<()> {
        let run = self.runner.clone().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "continuable subagent driver is unavailable",
            )
        })?;
        let id = child.id().to_owned();
        let first = child.local_events().len();
        let cancel = signal.child();
        let child_signal = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let reporter = state.reporter.clone();
        let task_id = id.clone();
        let task = thread::Builder::new()
            .name(format!("dshr-{name}"))
            .spawn(move || {
                let inbox = ChildInbox(receiver);
                let _notify = NotifyOnExit {
                    id: task_id,
                    reporter,
                };
                let result = match start {
                    ChildStart::Prompt(prompt) => {
                        run(&mut child, &child_signal, Some(prompt), &inbox)
                    }
                    ChildStart::Relay(delivery) => delivery
                        .commit(&mut child, true, &child_signal)
                        .and_then(|accepted| {
                            if accepted {
                                run(&mut child, &child_signal, None, &inbox)
                            } else {
                                child_signal.check()
                            }
                        }),
                };
                Closing::read(&child, first, &child_signal, result)
            })?;
        state.active.insert(
            id,
            Child {
                name: name.into(),
                cancel,
                task,
                mailbox: Some(sender),
            },
        );
        Ok(())
    }

    pub(crate) fn running_continuable_ids(&self) -> io::Result<Vec<String>> {
        let state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?;
        Ok(state
            .active
            .iter()
            .filter(|(_, child)| child.mailbox.is_some() && !child.task.is_finished())
            .map(|(id, _)| id.clone())
            .collect())
    }

    pub(crate) fn send_message(
        &self,
        parent: &mut Session,
        target: &str,
        text: &str,
        signal: &Cancellation,
    ) -> io::Result<String> {
        signal.check()?;
        let id = new_id()?;
        let message = json!({"id":id,"role":"user",
            "content":[{"type":"text","text":"Agent lead sent a message: "},{"type":"text","text":text}],
            "source":{"kind":"agent-message","form":"relay","senderSessionId":parent.id()}});
        let deadline = Instant::now() + Duration::from_secs(8);
        self.checkpoint(parent, TurnBoundary::BeforeNextStep, signal)?;
        let mailbox = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?
            .active
            .get(target)
            .and_then(|child| child.mailbox.clone());
        if let Some(mailbox) = mailbox {
            let (relay, receipt) = Delivery::new(message.clone());
            if mailbox.send(relay).is_ok() && receipt.wait(signal, deadline)? {
                return Ok(id);
            }
            self.checkpoint(parent, TurnBoundary::BeforeNextStep, signal)?;
        }
        signal.check()?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?;
        if state.active.contains_key(target) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "target is still stopping or does not accept messages",
            ));
        }
        if state.active.len() >= self.max_active {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "subagent active limit reached",
            ));
        }
        let child = parent.reopen_continuable_child(target)?;
        validate_composition(child.delegation_descriptor())?;
        let name = parent
            .local_events()
            .iter()
            .find(|event| event["type"] == "subagent/catalog" && event["data"]["childId"] == target)
            .and_then(|event| event["data"]["name"].as_str())
            .ok_or_else(|| invalid("missing child name"))?;
        let (relay, receipt) = Delivery::new(message);
        self.launch_continuable(&mut state, child, name, signal, ChildStart::Relay(relay))?;
        drop(state);
        if !receipt.wait(signal, deadline)? {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "subagent stopped before message acceptance",
            ));
        }
        Ok(id)
    }

    pub(crate) fn interrupt(&self, target: &str) -> io::Result<()> {
        let state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?;
        if let Some(child) = state
            .active
            .get(target)
            .filter(|child| child.mailbox.is_some())
        {
            child.cancel.cancel();
        }
        Ok(())
    }

    pub(crate) fn checkpoint(
        &self,
        parent: &mut Session,
        boundary: TurnBoundary,
        cancel: &Cancellation,
    ) -> io::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))?;
        if matches!(boundary, TurnBoundary::AfterTurn) {
            state.stop();
            return Ok(());
        }
        let idle = matches!(boundary, TurnBoundary::Idle);
        let mut ready: Vec<_> = state.completed.try_iter().collect();
        if idle && ready.is_empty() && !state.active.is_empty() {
            while !cancel.is_cancelled() {
                match state.completed.recv_timeout(Duration::from_millis(20)) {
                    Ok(id) => {
                        ready.push(id);
                        ready.extend(state.completed.try_iter());
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => (),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(io::Error::other("subagent completion channel closed"));
                    }
                }
            }
        }
        if cancel.is_cancelled() {
            return Ok(());
        }
        let mut notices = Vec::new();
        for id in ready {
            let Some(child) = state.active.remove(&id) else {
                return Err(io::Error::other("unknown subagent completion"));
            };
            let result = child.task.join().unwrap_or(Closing {
                reason: "error",
                text: Vec::new(),
            });
            notices.push(result.notice(&id, &child.name, child.mailbox.is_some())?);
        }
        parent.queue_background_messages(notices, idle)
    }
}

impl Drop for Subagents {
    fn drop(&mut self) {
        self.state
            .get_mut()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
    }
}

impl State {
    fn stop(&mut self) {
        for child in self.active.values() {
            child.cancel.cancel();
        }
        for child in std::mem::take(&mut self.active).into_values() {
            let _ = child.task.join();
        }
    }
}

impl Closing {
    fn read(session: &Session, first: usize, cancel: &Cancellation, run: io::Result<()>) -> Self {
        let events = &session.local_events()[first..];
        let terminal = events
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/end");
        let reason = match terminal.and_then(|event| event["data"]["reason"]["kind"].as_str()) {
            Some("completed") if run.is_ok() => "completed",
            Some("max-tokens") => "max-tokens",
            Some("aborted") => "aborted",
            None if cancel.is_cancelled() => "aborted",
            _ => "error",
        };
        let text = events
            .iter()
            .rev()
            .filter(|event| event["type"] == "assistant/message")
            .filter_map(|event| event["data"]["message"]["content"].as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|block| {
                        block["type"] == "text"
                            && block["text"].as_str().is_some_and(|text| !text.is_empty())
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .find(|blocks| !blocks.is_empty())
            .unwrap_or_default();
        Self { reason, text }
    }

    fn notice(self, id: &str, name: &str, continuable: bool) -> io::Result<Value> {
        let ending = match self.reason {
            "completed" if continuable => "finished. Use send_message to continue its session.",
            "completed" => "finished. It cannot receive follow-up messages.",
            "aborted" => "was stopped before it finished.",
            "max-tokens" => "ran out of room before it finished.",
            _ => "failed before it finished.",
        };
        let summary = format!("Background subagent {name} {ending}");
        let detail = if self.text.is_empty() {
            "It left no closing message."
        } else {
            "Its closing message:"
        };
        let mut content = vec![
            json!({"type":"text","text":summary}),
            json!({"type":"text","text":detail}),
        ];
        content.extend(self.text);
        Ok(
            json!({"id":new_id()?,"role":"user","content":content,"source":{
                "kind":"subagent-settled","form":"notice","summary":summary,"stopReason":self.reason,"senderSessionId":id,
            }}),
        )
    }
}

pub(crate) fn workflow_result(
    session: &Session,
    cancel: &Cancellation,
    result: io::Result<()>,
    structured: bool,
) -> Value {
    let closing = Closing::read(session, 0, cancel, result);
    let mut value = json!({"output": closing.text, "stopReason": closing.reason});
    if structured && closing.reason == "completed" {
        let captured = session.local_events().iter().rev().find_map(|event| {
            if event["type"] != "tool/result" || event["data"]["message"]["isError"] != false {
                return None;
            }
            let [source] = event["sourceEventSeqs"].as_array()?.as_slice() else {
                return None;
            };
            let source = usize::try_from(source.as_u64()?).ok()?;
            let call = session.events().get(source)?;
            if call["type"] != "tool/call"
                || call["data"]["name"] != crate::workflow_cli::STRUCTURED_OUTPUT
                || call["data"]["callId"] != event["data"]["message"]["toolCallId"]
            {
                return None;
            }
            call["data"]["arguments"].as_str()
        });
        if let Some(captured) = captured {
            value["structuredJson"] = json!(captured);
        } else {
            value["stopReason"] = json!("error");
        }
    }
    value
}

pub(crate) fn configured_max_active(service: &Value) -> io::Result<usize> {
    service.get("maxActiveSubagents").map_or(Ok(8), |value| {
        value
            .as_u64()
            .filter(|n| (1..(1_u64 << 53)).contains(n))
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| invalid("subagent.maxActiveSubagents must be a positive safe integer"))
    })
}

fn activation(name: &str) -> ToolReply {
    ToolReply::text(
        format!("started subagent {name}"),
        Some(json!({"kind":"activation","name":name})),
    )
}

pub(crate) fn validate_composition(descriptor: &Value) -> io::Result<()> {
    let allow = &descriptor["toolFilter"]["allow"];
    if !matches!(descriptor["provider"].as_str(), Some("spawn" | "fork"))
        || descriptor["agentProvider"] != "deepseek-official"
        || descriptor["agentModel"].as_str().is_none_or(str::is_empty)
        || !descriptor["persona"].is_null()
        || descriptor["toolFilter"]
            .as_object()
            .is_none_or(|object| object.len() != 1)
        || allow
            .as_array()
            .is_none_or(|array| array.iter().any(|item| !item.is_string()))
        || descriptor["agentReasoningEffort"]
            .as_str()
            .is_none_or(|effort| dshr_agent_core::ReasoningEffort::parse(effort).is_err())
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "subagent has no supported frozen model and tool scope",
        ));
    }
    Ok(())
}

fn depth(
    profile: &ProfilePlan,
    service: &Value,
    provider: &str,
    id: &str,
    name: &str,
) -> io::Result<u64> {
    let provider_id = format!("subagent-{provider}-in-process");
    let config =
        profile.enabled_config(&provider_id, &format!("@deepseek-ai/dsh-{provider_id}"))?;
    let tool = profile.enabled_config(id, "@deepseek-ai/dsh-tool-subagent")?;
    if !literal(config, &["providerName"])
        || !literal(
            tool,
            &[
                "provider",
                "toolName",
                "maxDepth",
                "modelSelection",
                "modelDiscovery",
            ],
        )
        || config
            .get("providerName")
            .is_some_and(|value| value != provider)
        || tool.get("provider").is_some_and(|value| value != provider)
        || tool.get("toolName").is_some_and(|value| value != name)
        || ["modelSelection", "modelDiscovery"]
            .iter()
            .any(|key| tool.get(*key).is_some_and(|value| value != false))
    {
        return Err(invalid(
            "use the original DSH runner for this subagent profile",
        ));
    }
    tool.get("maxDepth")
        .or_else(|| service.get("maxDepth"))
        .map_or(Ok(1), |value| {
            value
                .as_u64()
                .filter(|depth| *depth <= 1)
                .ok_or_else(|| invalid("native subagent supports delegation depth 0 or 1"))
        })
}

fn literal(value: &Value, keys: &[&str]) -> bool {
    value.is_null()
        || value
            .as_object()
            .is_some_and(|map| map.keys().all(|key| keys.contains(&key.as_str())))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
