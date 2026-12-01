use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use dshr_agent_core::{
    Cancellation, ChildSpawnScope, Model, ModelDelta, ModelInput, ModelOutput, SandboxMode,
    Session, ToolCall,
};
use serde_json::{Value, json};

pub(crate) type RunChild =
    Arc<dyn Fn(&mut Session, &Cancellation, ChildRequest) -> io::Result<()> + Send + Sync>;

pub(crate) struct ChildRequest {
    pub(crate) prompt: String,
    pub(crate) schema: Option<Value>,
    pub(crate) route: ChildRoute,
}

#[derive(Clone, Default)]
pub(crate) enum ChildRoute {
    #[default]
    Inherited,
    Model(String),
    Unavailable(UnavailableModel),
}

#[derive(Clone)]
pub(crate) struct UnavailableModel {
    provider: String,
    model: String,
}

impl Model for UnavailableModel {
    fn provider(&self) -> &str {
        &self.provider
    }

    fn name(&self) -> &str {
        &self.model
    }

    fn stream(
        &mut self,
        _input: ModelInput<'_>,
        cancellation: &Cancellation,
        _emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        cancellation.check()?;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "workflow adapter does not provide model provider {:?}",
                self.provider
            ),
        ))
    }
}

pub(crate) const STRUCTURED_OUTPUT: &str = "structured_output";
pub(crate) const STRUCTURED_INSTRUCTION: &str = "When you have your final answer, you MUST report it by calling the `structured_output` tool with arguments matching its parameter schema exactly. Do not finish with a plain text answer: only the tool call counts as your result.";

pub(crate) fn structured_definition(schema: &Value) -> dshr_agent_core::ToolDefinition {
    dshr_agent_core::ToolDefinition {
        name: STRUCTURED_OUTPUT.into(),
        description: "Report your final structured result. Call this exactly once, when your answer is complete; the arguments must match this tool's parameter schema exactly.".into(),
        input_schema: schema.clone(),
    }
}

pub(crate) fn submit_structured(
    validator: &jsonschema::Validator,
    call: &ToolCall,
) -> io::Result<dshr_agent_core::ToolReply> {
    use dshr_agent_core::ToolReply;
    let parsed: Value = match serde_json::from_str(&call.arguments) {
        Ok(value) => value,
        Err(error) => {
            return Ok(ToolReply::failure(
                format!("Error: invalid arguments: {error}"),
                "ToolArgsError",
                "INVALID_ARGS",
            ));
        }
    };
    if let Err(error) = validator.validate(&parsed) {
        return Ok(ToolReply::failure(
            format!("Error: invalid arguments: {error}"),
            "ToolArgsError",
            "INVALID_ARGS",
        ));
    }
    Ok(ToolReply::text("Structured output recorded.".into(), None))
}

pub(crate) struct WorkflowCall<'a> {
    session: &'a mut Session,
    call: &'a ToolCall,
    mode: SandboxMode,
    children: WorkflowChildren,
    flushed: bool,
}

impl<'a> WorkflowCall<'a> {
    pub(crate) fn new(
        session: &'a mut Session,
        call: &'a ToolCall,
        cancellation: &'a Cancellation,
        run_child: Option<RunChild>,
        capacity: usize,
    ) -> io::Result<Self> {
        cancellation.check()?;
        let (cwd, mode) = workflow_context(session, call)?;
        Ok(Self {
            session,
            call,
            mode,
            children: WorkflowChildren::new(cancellation, run_child, cwd, Value::Null, capacity),
            flushed: false,
        })
    }

    pub(crate) fn request(&mut self, selection: &Value) -> Value {
        self.children.selection = selection.clone();
        json!({"header": self.session.header(), "events": self.session.events(),
            "modelSelection": selection, "callId": self.call.id, "name": self.call.name,
            "arguments": self.call.arguments, "cwd": self.children.cwd, "mode": self.mode.name()})
    }

    pub(crate) fn callback(&mut self, operation: &str, mut packet: Value) -> io::Result<Value> {
        match operation {
            "workflow/isCancelled" => {
                return Ok(json!({"cancelled": self.children.cancel.is_cancelled()}));
            }
            "session/flush" => {
                if self.flushed || self.children.active() != 0 {
                    return Err(invalid(
                        "workflow must dispose its children before committing",
                    ));
                }
                let cursor = packet["startSeq"]
                    .as_u64()
                    .ok_or_else(|| invalid("missing workflow checkpoint position"))?;
                let Value::Array(events) = packet["events"].take() else {
                    return Err(invalid("invalid workflow checkpoint batch"));
                };
                let next = self.session.commit_workflow(
                    cursor,
                    events,
                    self.call,
                    self.children.known(),
                )?;
                self.flushed = true;
                return Ok(json!({"nextSeq":next}));
            }
            "workflow/startChild" | "workflow/pollChild" | "workflow/disposeChild"
                if !self.flushed => {}
            _ => return Err(invalid("unexpected workflow callback")),
        }
        if operation == "workflow/startChild" && self.children.needs_scope() {
            let scope = self.session.child_spawn_scope(Some(&self.children.cwd), 1);
            match scope {
                Ok(scope) => self.children.set_scope(scope),
                Err(error) => return Ok(json!({"error": error.to_string()})),
            }
        }
        self.children.callback(operation, &packet)
    }

    pub(crate) fn verify_result(&self, reply: &Value) -> io::Result<()> {
        if self.children.active() != 0
            || reply["nextSeq"].as_u64() != Some(self.session.events().len() as u64)
            || !self.flushed && reply["result"]["isError"] != true
        {
            return Err(invalid(
                "workflow result does not match its session checkpoint",
            ));
        }
        Ok(())
    }
}

pub(crate) fn workflow_context(
    session: &Session,
    call: &ToolCall,
) -> io::Result<(PathBuf, SandboxMode)> {
    let mode = session.workflow_sandbox(call)?;
    crate::shell_workspace::check(session.workspace())?;
    let cwd = crate::workspace_context::working_directory(session)?;
    if !cwd
        .canonicalize()?
        .starts_with(session.workspace().canonicalize()?)
    {
        return Err(invalid(
            "workflow working directory is outside its workspace",
        ));
    }
    Ok((cwd, mode))
}

pub(crate) struct WorkflowChildren {
    cancel: Cancellation,
    run_child: Option<RunChild>,
    cwd: PathBuf,
    selection: Value,
    capacity: usize,
    spawn_scope: Option<ChildSpawnScope>,
    children: BTreeMap<String, Child>,
    known_children: BTreeSet<String>,
}

impl WorkflowChildren {
    pub(crate) fn new(
        cancel: &Cancellation,
        run_child: Option<RunChild>,
        cwd: PathBuf,
        selection: Value,
        capacity: usize,
    ) -> Self {
        Self {
            cancel: cancel.child(),
            run_child,
            cwd,
            selection,
            capacity,
            spawn_scope: None,
            children: BTreeMap::new(),
            known_children: BTreeSet::new(),
        }
    }

    fn needs_scope(&self) -> bool {
        self.run_child.is_some() && self.spawn_scope.is_none()
    }

    pub(crate) fn set_scope(&mut self, scope: ChildSpawnScope) {
        self.spawn_scope = Some(scope);
    }

    pub(crate) fn active(&self) -> usize {
        self.children.len()
    }

    pub(crate) fn has_capacity(&self, active: usize) -> bool {
        active < self.capacity
    }

    pub(crate) fn known(&self) -> &BTreeSet<String> {
        &self.known_children
    }

    pub(crate) fn callback(&mut self, operation: &str, packet: &Value) -> io::Result<Value> {
        let result = if operation == "workflow/startChild" {
            self.start_child(packet)
        } else if matches!(operation, "workflow/pollChild" | "workflow/disposeChild") {
            let id = packet["childId"]
                .as_str()
                .ok_or_else(|| invalid("missing workflow child identifier"))?;
            if operation == "workflow/disposeChild" {
                self.children
                    .remove(id)
                    .map(|_| json!({"disposed":true}))
                    .ok_or_else(|| invalid("unknown workflow child"))
            } else {
                self.children
                    .get_mut(id)
                    .ok_or_else(|| invalid("unknown workflow child"))
                    .and_then(Child::poll)
            }
        } else {
            return Err(invalid("unexpected workflow child callback"));
        };
        Ok(result.unwrap_or_else(|error| json!({"error": error.to_string()})))
    }

    fn start_child(&mut self, packet: &Value) -> io::Result<Value> {
        self.cancel.check()?;
        let run = self
            .run_child
            .clone()
            .ok_or_else(|| invalid("workflow children require the DeepSeek adapter"))?;
        if self.children.len() >= self.capacity || self.known_children.len() >= 1000 {
            return Err(invalid("workflow child limit reached"));
        }
        if packet["cwd"] != json!(self.cwd) {
            return Err(invalid(
                "workflow child must use the authorized working directory",
            ));
        }
        let selection = &packet["selection"];
        if !selection.is_null()
            && selection.as_object().is_none_or(|selection| {
                selection
                    .keys()
                    .any(|key| !matches!(key.as_str(), "provider" | "model"))
            })
        {
            return Err(invalid("invalid workflow child model selection"));
        }
        let option = |key| {
            selection
                .get(key)
                .or_else(|| self.selection.get(key))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty() && name.trim() == *name)
                .ok_or_else(|| {
                    invalid("workflow child model selection requires non-blank normalized names")
                })
        };
        let provider = option("provider")?;
        let model = option("model")?;
        let route = if self.selection["provider"] != provider {
            ChildRoute::Unavailable(UnavailableModel {
                provider: provider.into(),
                model: model.into(),
            })
        } else if self.selection["model"] != model {
            ChildRoute::Model(model.into())
        } else {
            ChildRoute::Inherited
        };
        let prompt = packet["prompt"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid("workflow child requires a text prompt"))?
            .to_owned();
        let label = packet["label"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid("workflow child requires a label"))?;
        let schema = packet
            .get("schema")
            .filter(|schema| !schema.is_null())
            .cloned();
        if schema
            .as_ref()
            .is_some_and(|schema| schema["type"] != "object")
        {
            return Err(invalid(
                "workflow structured result requires an object schema",
            ));
        }
        let structured = schema.is_some();
        let scope = self
            .spawn_scope
            .as_ref()
            .ok_or_else(|| invalid("workflow child has no spawn authority"))?;
        let mut child = scope.spawn(label)?;
        let id = child.id().to_owned();
        let cancel = self.cancel.child();
        let signal = cancel.clone();
        let task = thread::Builder::new().spawn(move || {
            let result = run(
                &mut child,
                &signal,
                ChildRequest {
                    prompt,
                    schema,
                    route,
                },
            );
            crate::subagent_cli::workflow_result(&child, &signal, result, structured)
        })?;
        self.children.insert(
            id.clone(),
            Child {
                cancel,
                task: Some(task),
                settled: None,
            },
        );
        self.known_children.insert(id.clone());
        Ok(json!({"childId": id}))
    }
}

impl Drop for WorkflowChildren {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Child {
    cancel: Cancellation,
    task: Option<JoinHandle<Value>>,
    settled: Option<Value>,
}

impl Child {
    fn poll(&mut self) -> io::Result<Value> {
        if self.task.as_ref().is_some_and(|task| task.is_finished()) {
            let task = self.task.take().expect("settled workflow child");
            self.settled = Some(
                task.join()
                    .map_err(|_| invalid("workflow child panicked"))?,
            );
        }
        Ok(json!({"settled": self.settled}))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            self.cancel.cancel();
            let _ = task.join();
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
