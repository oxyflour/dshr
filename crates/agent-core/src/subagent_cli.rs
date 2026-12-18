use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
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

use crate::subagent_delivery::{ChildInbox, Delivery, Receipt};
use crate::subagent_models::{bad_arguments, present_string};
use crate::{InteractiveDelegation, InteractiveInput};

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
    advertise_relay: bool,
    team_board: Option<crate::team_board::TeamBoard>,
}

struct State {
    active: BTreeMap<String, Child>,
    names: BTreeSet<String>,
    completed: Receiver<String>,
    reporter: Sender<String>,
    notices: Vec<Value>,
    closed: bool,
}

pub(crate) struct DesktopSubagentTree {
    pub(crate) root: String,
    pub(crate) input: InteractiveInput,
    signal: Cancellation,
    supervisor: OnceLock<Weak<Subagents>>,
}

impl DesktopSubagentTree {
    pub(crate) fn new(root: &str, input: InteractiveInput, signal: &Cancellation) -> Self {
        Self {
            root: root.into(),
            input,
            signal: signal.clone(),
            supervisor: OnceLock::new(),
        }
    }

    pub(crate) fn bind(&self, supervisor: &Arc<Subagents>) {
        assert!(self.supervisor.set(Arc::downgrade(supervisor)).is_ok());
    }

    pub(crate) fn supervisor(&self) -> Option<Arc<Subagents>> {
        if self.signal.is_cancelled() {
            return None;
        }
        self.supervisor.get()?.upgrade()
    }
}

pub(crate) struct SubagentTurnOwner<'a>(pub(crate) &'a Subagents);

pub(crate) struct DesktopRelay<'a> {
    pub(crate) tree: &'a DesktopSubagentTree,
    pub(crate) desktop: &'a InteractiveDelegation,
    pub(crate) input: Option<&'a InteractiveInput>,
    pub(crate) inbox: Option<&'a ChildInbox>,
    pub(crate) sender_name: &'a str,
    pub(crate) target: &'a str,
    pub(crate) target_name: &'a str,
}

impl Drop for SubagentTurnOwner<'_> {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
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
    omit_closing_text: bool,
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
pub(crate) struct Arguments {
    #[serde(skip)]
    fork: bool,
    name: Option<String>,
    cwd: Option<String>,
    description: String,
    prompt: String,
    #[serde(default, deserialize_with = "present_string")]
    provider: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    model: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    reasoning_effort: Option<String>,
}

impl Arguments {
    #[allow(clippy::result_large_err)]
    pub(crate) fn parse(call: &ToolCall) -> Result<Self, ToolReply> {
        let mut args: Self = serde_json::from_str(&call.arguments).map_err(|_| {
            bad_arguments("Error: subagent requires description and prompt strings")
        })?;
        if args.description.trim().is_empty() || args.prompt.trim().is_empty() {
            return Err(bad_arguments(
                "Error: subagent requires description and prompt strings",
            ));
        }
        args.fork = call.name == FORK_TOOL;
        Ok(args)
    }

    pub(crate) fn requested_model(&self) -> [Option<&str>; 3] {
        [
            self.provider.as_deref(),
            self.model.as_deref(),
            self.reasoning_effort.as_deref(),
        ]
    }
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
        Ok(Self::with_limits(
            parent,
            runner,
            spawn_depth,
            fork_depth,
            max_active,
            true,
        ))
    }

    pub(crate) fn with_limits(
        parent: &Session,
        runner: Option<ChildRunner>,
        spawn_depth: u64,
        fork_depth: u64,
        max_active: usize,
        advertise_relay: bool,
    ) -> Self {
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
        Self {
            state: Mutex::new(State {
                active: BTreeMap::new(),
                names,
                reporter,
                completed,
                notices: Vec::new(),
                closed: false,
            }),
            spawn_depth,
            fork_depth,
            max_active,
            runner,
            advertise_relay,
            team_board: None,
        }
    }

    pub(crate) fn with_team_board(mut self, board: Option<crate::team_board::TeamBoard>) -> Self {
        self.team_board = board;
        self
    }

    pub(crate) fn team_board(&self) -> Option<&crate::team_board::TeamBoard> {
        self.team_board.as_ref()
    }

    fn team_member_name(&self, id: &str) -> io::Result<Option<String>> {
        let state = self.lock()?;
        Ok(state
            .active
            .get(id)
            .filter(|child| {
                child.mailbox.is_some() && !child.task.is_finished() && !child.cancel.is_cancelled()
            })
            .map(|child| child.name.clone()))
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

    pub(crate) fn definition(
        name: &'static str,
        continuable: bool,
        relay_tool: bool,
        model_selection: bool,
    ) -> ToolDefinition {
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
            let continuation = if relay_tool {
                "Use send_message to continue the child session."
            } else {
                "The child accepts follow-up messages from its conversation."
            };
            description
                .replace(
                    " and the child does not accept follow-up messages.",
                    &format!(". {continuation}"),
                )
                .replace(
                    "This backend does not accept follow-up messages.",
                    continuation,
                )
        } else {
            description.into()
        };
        let mut definition = ToolDefinition {
            name: name.into(),
            description,
            input_schema: json!({"type":"object","properties":{
                "cwd":{"type":"string","description":"Child working directory. Relative paths use your current directory."},
                "description":{"type":"string","description":"Short description of the delegated task for display."},
                "name":{"type":"string","description":"Optional short name unique among your children. Omit it to use agent-1, agent-2, and so on."},
                "prompt":{"type":"string","description":prompt},
            }, "required":["description","prompt"],"additionalProperties":false}),
        };
        if model_selection {
            definition.description.push_str(
                " Omit provider, model and reasoning_effort to inherit the parent route.",
            );
            let properties = &mut definition.input_schema["properties"];
            properties["provider"] =
                json!({"type":"string","description":"Child LLM provider id. Requires model."});
            properties["model"] =
                json!({"type":"string","description":"Exact child model id. Requires provider."});
            properties["reasoning_effort"] = json!({"type":"string","description":"Reasoning effort for an explicit route. Omit to use the model default."});
        }
        definition
    }

    pub(crate) fn start(
        &self,
        parent: &mut Session,
        args: Arguments,
        cancellation: &Cancellation,
        composition: Option<&Value>,
        run: impl FnOnce(&mut Session, &Cancellation, String) -> io::Result<()> + Send + 'static,
    ) -> io::Result<ToolReply> {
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
        let fork = args.fork;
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
        if let Some(composition) = composition {
            let descriptor = child.delegation_descriptor();
            if composition.get("agentReasoningEffort").is_none() {
                crate::cli::check_interactive_child_descriptor(descriptor)?;
            } else {
                validate_composition(descriptor)?;
            }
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
        parent.publish_one_shot_child(&mut child)?;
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
        self.deliver_message(parent, target, text, signal, None)
    }

    pub(crate) fn send_interactive_message(
        &self,
        parent: &mut Session,
        target: &str,
        name: &str,
        text: &str,
        signal: &Cancellation,
        desktop: &crate::InteractiveDelegation,
    ) -> io::Result<String> {
        self.deliver_message(parent, target, text, signal, Some((desktop, name)))
    }

    pub(crate) fn send_tree_message(
        &self,
        sender: &mut Session,
        text: &str,
        signal: &Cancellation,
        relay: DesktopRelay<'_>,
    ) -> io::Result<String> {
        signal.check()?;
        relay.tree.signal.check()?;
        let id = new_id()?;
        let message = json!({"id":id,"role":"user",
            "content":[{"type":"text","text":format!("Agent {} sent a message: ", relay.sender_name)},
                {"type":"text","text":text}],
            "source":{"kind":"agent-message","form":"relay","senderSessionId":sender.id()}});
        let deadline = Instant::now() + Duration::from_secs(8);
        let wait = |sender: &mut Session, receipt: Receipt| {
            receipt.wait_while(signal, deadline, || {
                if let Some(inbox) = relay.inbox {
                    inbox.drain(sender, false, signal)?;
                }
                if let Some(input) = relay.input {
                    input.checkpoint(sender, TurnBoundary::BeforeNextStep, signal, false)?;
                }
                Ok(())
            })
        };
        if relay.target == relay.tree.root {
            let (delivery, receipt) = Delivery::from_sender(message, signal);
            relay.tree.input.submit_relay(delivery)?;
            return if wait(sender, receipt)? {
                Ok(id)
            } else {
                Err(invalid("the root closed its inbox"))
            };
        }
        let mailbox = {
            let mut state = self.lock()?;
            if state.closed {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "the subagent tree is closing",
                ));
            }
            state.collect_ready(self.advertise_relay)?;
            state
                .active
                .get(relay.target)
                .and_then(|child| child.mailbox.clone())
        };
        if let Some(mailbox) = mailbox {
            let (delivery, receipt) = Delivery::from_sender(message.clone(), signal);
            if mailbox.send(delivery).is_ok() && wait(sender, receipt)? {
                return Ok(id);
            }
        }
        if let Some(active) = (relay.desktop.active_child)(relay.target) {
            let (delivery, receipt) = Delivery::from_sender(message.clone(), signal);
            if active.input.submit_relay(delivery).is_ok() && wait(sender, receipt)? {
                return Ok(id);
            }
        }
        signal.check()?;
        relay.tree.signal.check()?;
        let child = sender.restore_interactive_tree_member(&relay.tree.root, relay.target)?;
        crate::cli::check_interactive_child_descriptor(child.delegation_descriptor())?;
        let (delivery, receipt) = Delivery::from_sender(message, signal);
        {
            let mut state = self.lock()?;
            state.collect_ready(self.advertise_relay)?;
            if state.closed || state.active.contains_key(relay.target) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "the target is closing",
                ));
            }
            if state.active.len() >= self.max_active {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "subagent active limit reached",
                ));
            }
            self.launch_continuable(
                &mut state,
                child,
                relay.target_name,
                &relay.tree.signal,
                ChildStart::Relay(delivery),
            )?;
        }
        if wait(sender, receipt)? {
            Ok(id)
        } else {
            Err(invalid("subagent stopped before message acceptance"))
        }
    }

    fn deliver_message(
        &self,
        parent: &mut Session,
        target: &str,
        text: &str,
        signal: &Cancellation,
        desktop: Option<(&crate::InteractiveDelegation, &str)>,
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
        if let Some((desktop, _)) = desktop
            && let Some(active) = (desktop.active_child)(target)
        {
            let (relay, receipt) = Delivery::new(message.clone());
            if active.input.submit_relay(relay).is_ok() && receipt.wait(signal, deadline)? {
                return Ok(id);
            }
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
        let (child, name) = if let Some((_, name)) = desktop {
            let child = parent.reopen_interactive_descendant(target)?;
            crate::cli::check_interactive_child_descriptor(child.delegation_descriptor())?;
            (child, name)
        } else {
            let child = parent.reopen_continuable_child(target)?;
            validate_composition(child.delegation_descriptor())?;
            let name = parent
                .local_events()
                .iter()
                .find(|event| {
                    event["type"] == "subagent/catalog" && event["data"]["childId"] == target
                })
                .and_then(|event| event["data"]["name"].as_str())
                .ok_or_else(|| invalid("missing child name"))?;
            (child, name)
        };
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
        self.checkpoint_while(parent, boundary, cancel, || true)
    }

    pub(crate) fn checkpoint_while(
        &self,
        parent: &mut Session,
        boundary: TurnBoundary,
        cancel: &Cancellation,
        can_wait: impl Fn() -> bool,
    ) -> io::Result<()> {
        if matches!(boundary, TurnBoundary::AfterTurn) {
            return self.stop();
        }
        let idle = matches!(boundary, TurnBoundary::Idle);
        let notices = loop {
            if cancel.is_cancelled() {
                return Ok(());
            }
            if let Some(board) = &self.team_board {
                board.checkpoint(parent, cancel, |id| self.team_member_name(id))?;
            }
            let mut state = self.lock()?;
            state.collect_ready(self.advertise_relay)?;
            if !idle || !state.notices.is_empty() || state.active.is_empty() || !can_wait() {
                break std::mem::take(&mut state.notices);
            }
            drop(state);
            thread::sleep(Duration::from_millis(20));
        };
        parent.queue_background_messages(notices, idle)
    }

    fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("subagent state is poisoned"))
    }

    fn stop(&self) -> io::Result<()> {
        let children = {
            let mut state = self.lock()?;
            state.closed = true;
            std::mem::take(&mut state.active)
        };
        stop_children(children);
        Ok(())
    }
}

impl Drop for Subagents {
    fn drop(&mut self) {
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(|error| error.into_inner());
        stop_children(std::mem::take(&mut state.active));
    }
}

impl State {
    fn collect_ready(&mut self, advertise_relay: bool) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        for id in self.completed.try_iter() {
            let Some(child) = self.active.remove(&id) else {
                return Err(io::Error::other("unknown subagent completion"));
            };
            let result = child.task.join().unwrap_or(Closing {
                reason: "error",
                text: Vec::new(),
                omit_closing_text: false,
            });
            self.notices.push(result.notice(
                &id,
                &child.name,
                child.mailbox.is_some(),
                advertise_relay,
            )?);
        }
        Ok(())
    }
}

fn stop_children(children: BTreeMap<String, Child>) {
    for child in children.values() {
        child.cancel.cancel();
    }
    for child in children.into_values() {
        let _ = child.task.join();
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
        Self {
            reason,
            text,
            omit_closing_text: session.omit_subagent_closing_text,
        }
    }

    fn notice(
        self,
        id: &str,
        name: &str,
        continuable: bool,
        advertise_relay: bool,
    ) -> io::Result<Value> {
        let ending = match self.reason {
            "completed" if continuable && advertise_relay => {
                "finished. Use send_message to continue its session."
            }
            "completed" if continuable => "finished.",
            "completed" => "finished. It cannot receive follow-up messages.",
            "aborted" => "was stopped before it finished.",
            "max-tokens" => "ran out of room before it finished.",
            _ => "failed before it finished.",
        };
        let summary = format!("Background subagent {name} {ending}");
        let detail = if self.omit_closing_text {
            "It sent you a message just before finishing, so its closing message is omitted."
        } else if self.text.is_empty() {
            "It left no closing message."
        } else {
            "Its closing message:"
        };
        let mut content = vec![
            json!({"type":"text","text":summary}),
            json!({"type":"text","text":detail}),
        ];
        if !self.omit_closing_text {
            content.extend(self.text);
        }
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
