use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use dshr_agent_core::{
    Cancellation, ModelBlock, ModelDelta, ModelFinish, ModelOutput, ModelProducer, Session,
    SharedModelStream, SharedTools, StepInput, TextKind, ToolCall, ToolDefinition, ToolReply,
};
use dshr_plugin_host::SharedProfile;
use futures_util::future::join_all;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::plugins_cli::decode_tool_reply;
use dshr_agent_core::compat_model::{Delta, settle};

const MODEL_DEADLINE: Duration = Duration::from_secs(900);

pub(crate) struct SharedCordis {
    worker: SharedProfile,
    runtime: Runtime,
    workspace: PathBuf,
    pub(crate) definitions: Vec<ToolDefinition>,
    deadlines: BTreeMap<String, Duration>,
    model_stream: bool,
}

pub(crate) struct SharedSession<'a> {
    host: &'a SharedCordis,
    id: String,
    cursor: Cell<Option<usize>>,
    started: Cell<bool>,
}

impl SharedCordis {
    pub(crate) fn open(
        installation: &Path,
        home: Option<&Path>,
        workspace: &Path,
        overlays: &[PathBuf],
        tools: &[&str],
        native_agent_loop: bool,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let request = json!({"name":"headless", "workspace":workspace, "overlays":overlays,
            "tools":tools,"nativeAgentLoop":native_agent_loop});
        let (worker, mut capabilities) =
            runtime.block_on(SharedProfile::open(installation, home, request))?;
        let mut host = Self {
            worker,
            runtime,
            workspace: workspace.to_owned(),
            definitions: Vec::new(),
            deadlines: BTreeMap::new(),
            model_stream: capabilities["modelStream"] == true,
        };
        for (definition, deadline) in decode_definitions(capabilities["tools"].take(), tools)? {
            if let Some(deadline) = deadline {
                host.deadlines.insert(definition.name.to_string(), deadline);
            }
            host.definitions.push(definition);
        }
        Ok(host)
    }

    pub(crate) fn session(&self, session: &Session) -> io::Result<SharedSession<'_>> {
        if session.workspace() != self.workspace {
            return Err(invalid(
                "shared Cordis sessions must use the host's workspace",
            ));
        }
        Ok(SharedSession {
            host: self,
            id: session.id().to_owned(),
            cursor: Cell::new(None),
            started: Cell::new(false),
        })
    }

    pub(crate) fn drive(
        &self,
        session: &mut Session,
        mut options: Value,
        cancel: &Cancellation,
        notify: &mut dyn FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<bool> {
        let id = session.id().to_owned();
        let first = session.events().len();
        options["header"] = session.header().clone();
        options["eventCount"] = json!(first);
        let mut callback = |operation: &str, mut args: Value| {
            if args["sessionId"] != id {
                return Err(invalid("driver callback targets a different Rust session"));
            }
            match operation {
                "driver/read" => {
                    let from: usize = serde_json::from_value(args["from"].take())?;
                    let to: usize = serde_json::from_value(args["to"].take())?;
                    if to > first {
                        return Err(invalid("driver read exceeds its initial snapshot"));
                    }
                    Ok(json!(session.events().get(from..to).ok_or_else(|| {
                        invalid("driver read has invalid bounds")
                    })?))
                }
                "driver/append" => {
                    let from: usize = serde_json::from_value(args["fromSeq"].take())?;
                    let events = serde_json::from_value(args["events"].take())?;
                    for event in session.append_driver_events(from, events)? {
                        notify(event)?;
                    }
                    Ok(json!({"nextSeq":session.events().len()}))
                }
                _ => Err(invalid("unexpected shared driver callback")),
            }
        };
        let outcome = self.runtime.block_on(cancellable(
            cancel,
            self.worker.drive(options, &mut callback),
        ));
        if cancel.is_cancelled() {
            return Ok(true);
        }
        let outcome = outcome?;
        if outcome["sessionId"] != id
            || outcome["nextSeq"] != session.events().len()
            || !session.events()[first..]
                .iter()
                .any(|event| event["type"] == "turn/end")
        {
            return Err(invalid(
                "shared Cordis driver did not commit a terminal turn",
            ));
        }
        Ok(false)
    }
}

impl SharedSession<'_> {
    pub(crate) fn has_model_stream(&self) -> bool {
        self.host.model_stream
    }

    pub(crate) fn pre_step(
        &self,
        session: &Session,
        turn: u64,
        step: u64,
        messages: Vec<Value>,
        model_selection: &Value,
        cancel: &Cancellation,
    ) -> io::Result<StepInput> {
        let mut decision = self.host.runtime.block_on(async {
            let next = self.sync(session, cancel).await?;
            let request = json!({"sessionId":session.id(), "nextSeq":next, "turn":turn,
                "step":step, "messages":messages, "modelSelection":model_selection});
            cancellable(cancel, self.host.worker.pre_step(request)).await
        })?;
        match decision["kind"].as_str() {
            Some("reject") => Ok(StepInput::Reject),
            Some("enter") if decision["startsRequestSeries"] != true => {
                let Value::Array(messages) = decision["messages"].take() else {
                    return Err(invalid(
                        "the shared agent/pre-step did not return a message array",
                    ));
                };
                if messages.iter().any(|message| {
                    message["role"] != "user"
                        || !message["id"].is_string()
                        || !message["source"]["kind"].is_string()
                        || !message["content"].is_array()
                }) {
                    return Err(invalid(
                        "the shared agent/pre-step returned an invalid user message",
                    ));
                }
                Ok(StepInput::Enter(messages))
            }
            Some("enter") => Err(invalid(
                "the shared agent/pre-step cannot start a request series",
            )),
            _ => Err(invalid(
                "the shared agent/pre-step returned an invalid decision",
            )),
        }
    }

    async fn sync(&self, session: &Session, cancel: &Cancellation) -> io::Result<usize> {
        if session.id() != self.id {
            return Err(invalid(
                "shared Cordis binding does not match the Rust session",
            ));
        }
        let next = session.events().len();
        if self.cursor.get() == Some(next) {
            return Ok(next);
        }
        let from = self.cursor.get().unwrap_or(0);
        let events = session
            .events()
            .get(from..)
            .ok_or_else(|| invalid("shared Cordis cursor moved backwards"))?;
        let first = self.cursor.get().is_none();
        let request = json!({"sessionId":session.id(), "header":first.then(|| session.header()),
            "inheritedEventCount": first.then(|| session.inherited_event_count()), "fromSeq":from, "events":events});
        self.started.set(true);
        let result = cancellable(cancel, self.host.worker.sync(request)).await?;
        if result["nextSeq"] != next {
            return Err(invalid("shared Cordis did not confirm the synced session"));
        }
        self.cursor.set(Some(next));
        Ok(next)
    }
}

impl SharedModelStream for SharedSession<'_> {
    fn sync(&self, session: &Session, cancel: &Cancellation) -> io::Result<()> {
        self.host
            .runtime
            .block_on(self.sync(session, cancel))
            .map(|_| ())
    }

    fn stream(
        &self,
        request: Value,
        cancel: &Cancellation,
        produce: &mut ModelProducer<'_>,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        let next = self
            .cursor
            .get()
            .ok_or_else(|| invalid("model stream needs a synced session"))?;
        if request["sessionId"] != self.id {
            return Err(invalid("model stream does not match the shared session"));
        }
        let session_id = &self.id;
        let request = json!({"sessionId":session_id, "nextSeq":next, "options":request});
        let stop = cancel.child();
        let deadline = Instant::now() + MODEL_DEADLINE;
        let host = self.host;
        // Keep the adapter on the calling thread. Each pull lets it advance by
        // one chunk after forwarding the middleware's preceding deltas.
        thread::scope(|scope| {
            let (send, receive) = mpsc::channel::<io::Result<Value>>();
            let (notify, commands) = mpsc::channel();
            let relay_cancel = &stop;
            let task = thread::Builder::new()
                .name("dshr-model-stream".into())
                .spawn_scoped(scope, move || {
                    let mut native_error = None;
                    let mut finished = false;
                    let mut callback = |operation: &str, args: Value| {
                        if args["sessionId"] != *session_id || args["nextSeq"] != next {
                            return Err(invalid("model callback does not match the shared session"));
                        }
                        match operation {
                            "model/delta" => {
                                let delta = serde_json::from_value(args["delta"].clone())?;
                                notify.send(ModelCommand::Delta(delta))
                                    .map_err(|_| invalid("model delta has no Rust consumer"))?;
                                Ok(Value::Null)
                            }
                            "model/next" if !finished => {
                                notify.send(ModelCommand::Pull)
                                    .map_err(|_| invalid("model stream producer closed"))?;
                                loop {
                                    relay_cancel.check()?;
                                    if Instant::now() >= deadline {
                                        return Err(io::Error::new(io::ErrorKind::TimedOut, "shared model stream timed out"));
                                    }
                                    match receive.recv_timeout(Duration::from_millis(10)) {
                                        Ok(Ok(chunk)) => {
                                            finished = chunk["type"] == "finish";
                                            return Ok(chunk);
                                        }
                                        Ok(Err(error)) => {
                                            let kind = if error.kind() == io::ErrorKind::Interrupted { "aborted" } else { "error" };
                                            native_error = Some(error);
                                            finished = true;
                                            return Ok(json!({"type":"finish", "reason":{"kind":kind,
                                                "failure":{"code":"HOST_MODEL_FAILED","message":"Rust model stream failed"}}}));
                                        }
                                        Err(RecvTimeoutError::Timeout) => {}
                                        Err(RecvTimeoutError::Disconnected) =>
                                            return Err(invalid("model stream ended before finish")),
                                    }
                                }
                            }
                            _ => Err(invalid("unexpected shared model callback")),
                        }
                    };
                    let response = host.runtime.block_on(cancellable(relay_cancel,
                        host.worker.stream(request, &mut callback)));
                    relay_cancel.cancel();
                    let response = response?;
                    if let Some(error) = native_error
                        && (response["code"] == "HOST_MODEL_FAILED" || response["finish"] == "aborted")
                    {
                        return Err(error);
                    }
                    settle(response)
                })?;
            let mut consumer_error = None;
            let mut pull = || {
                while let Ok(command) = commands.recv() {
                    match command {
                        ModelCommand::Pull => return true,
                        ModelCommand::Delta(delta) => {
                            if let Err(error) = delta.emit(emit) {
                                consumer_error = Some(error);
                                stop.cancel();
                                return false;
                            }
                        }
                    }
                }
                false
            };
            if pull() {
                let stream_closed = || {
                    io::Error::new(
                        io::ErrorKind::Interrupted,
                        "the shared model stream consumer exited",
                    )
                };
                let mut send_chunk = |chunk: Value| {
                    let finish = chunk["type"] == "finish";
                    send.send(Ok(chunk)).map_err(|_| stream_closed())?;
                    if finish || pull() {
                        Ok(())
                    } else {
                        Err(stream_closed())
                    }
                };
                if let Err(error) = produce_chunks(&mut send_chunk, &stop, produce) {
                    let _ = send.send(Err(error));
                }
                pull();
            }
            let outcome = task
                .join()
                .map_err(|_| io::Error::other("shared model stream relay panicked"))?;
            consumer_error.map_or(outcome, Err)
        })
    }
}

enum ModelCommand {
    Pull,
    Delta(Delta),
}

fn produce_chunks(
    send: &mut dyn FnMut(Value) -> io::Result<()>,
    cancel: &Cancellation,
    produce: &mut ModelProducer<'_>,
) -> io::Result<()> {
    let mut started = BTreeMap::<usize, (&str, String)>::new();
    let output = produce(cancel, &mut |delta| {
        let ModelDelta::Text { index, kind, text } = delta else {
            // The shared driver emits tool blocks in sequence from the settled result below.
            return Ok(());
        };
        let kind = if kind == TextKind::Text {
            "text"
        } else {
            "reasoning"
        };
        let block = match started.entry(index) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                send(json!({"type":"block-start","index":index,"blockType":kind}))?;
                entry.insert((kind, String::new()))
            }
        };
        if kind != block.0 {
            return Err(invalid("model changed a streamed block's content type"));
        }
        block.1.push_str(text);
        let ty = if kind == "text" {
            "text-delta"
        } else {
            "reasoning-delta"
        };
        send(json!({"type":ty,"index":index,"text":text}))
    })?;
    let last_index = output
        .blocks
        .iter()
        .filter_map(|block| match block {
            ModelBlock::Text { index, .. } => Some(*index),
            ModelBlock::Tool(_) => None,
        })
        .chain(started.keys().copied())
        .max();
    let mut next_index = last_index.map_or(Some(0), |index| index.checked_add(1));
    for block in output.blocks {
        let (block_index, kind) = match block {
            ModelBlock::Text { index, kind } => (
                index,
                if kind == TextKind::Text {
                    "text"
                } else {
                    "reasoning"
                },
            ),
            ModelBlock::Tool(call) => {
                let index = next_index.ok_or_else(|| invalid("model block index overflow"))?;
                next_index = index.checked_add(1);
                send(json!({"type":"block-start","index":index,"blockType":"tool-call"}))?;
                send(
                    json!({"type":"tool-call-delta","index":index,"id":call.id,"name":call.name,
                    "argumentsDelta":call.arguments}),
                )?;
                send(
                    json!({"type":"block-end","index":index,"block":{"type":"tool-call",
                    "id":call.id,"name":call.name,"arguments":call.arguments}}),
                )?;
                continue;
            }
        };
        let text = if let Some((_, text)) = started.remove(&block_index) {
            text
        } else {
            send(json!({"type":"block-start","index":block_index,"blockType":kind}))?;
            String::new()
        };
        send(json!({"type":"block-end","index":block_index,"block":{"type":kind,"text":text}}))?;
    }
    if let Some(usage) = output.usage {
        send(json!({"type":"usage","usage":usage}))?;
    }
    let kind = match output.finish {
        ModelFinish::Stop => "stop",
        ModelFinish::ToolCalls => "tool-calls",
        ModelFinish::MaxTokens => "max-tokens",
    };
    let mut finish = json!({"type":"finish","reason":{"kind":kind}});
    if let Some(replay) = output.replay_state {
        finish["replayState"] = replay;
    }
    send(finish)
}

impl SharedTools for SharedSession<'_> {
    fn concurrent(
        &self,
        session: &Session,
        calls: &[&ToolCall],
        cancel: &Cancellation,
    ) -> io::Result<Vec<bool>> {
        self.host.runtime.block_on(async {
            let next = self.sync(session, cancel).await?;
            let calls: Vec<_> = calls
                .iter()
                .map(|call| json!({"name":call.name, "arguments":call.arguments}))
                .collect();
            let request = json!({"sessionId":self.id, "nextSeq":next, "calls":calls});
            let reply = cancellable(cancel, self.host.worker.plan(request)).await?;
            serde_json::from_value(reply).map_err(io::Error::from)
        })
    }

    fn execute(
        &self,
        session: &mut Session,
        calls: &[&ToolCall],
        cancel: &Cancellation,
    ) -> io::Result<Vec<ToolReply>> {
        self.host.runtime.block_on(async {
            let next = self.sync(session, cancel).await?;
            let identity = session.id().to_owned();
            let session = RefCell::new(session);
            let replies = join_all(calls.iter().map(|call| async {
                let mut checkpoint = |operation: &str, args: Value| {
                    if operation != "session/flush"
                        || args["sessionId"] != identity
                        || args["callId"] != call.id
                        || args["nextSeq"] != next
                    {
                        return Err(invalid(
                            "shared Cordis callback does not match its tool and session",
                        ));
                    }
                    let confirmed = session
                        .borrow_mut()
                        .confirm_shared_tool_checkpoint(call, next)?;
                    Ok(json!({"sessionId":identity, "callId":call.id, "nextSeq":confirmed}))
                };
                let request = json!({"sessionId":identity, "nextSeq":next, "name":call.name,
                    "callId":call.id, "arguments":call.arguments});
                let result = cancellable(
                    cancel,
                    self.host.worker.execute(
                        request,
                        self.host.deadlines.get(&call.name).copied(),
                        &mut checkpoint,
                    ),
                )
                .await
                .and_then(|result| decode_tool_reply(result, &call.name));
                match result {
                    Ok(reply) => reply,
                    Err(error) => match error.kind() {
                        io::ErrorKind::TimedOut => ToolReply::failure(
                            format!("Tool {} timed out", call.name),
                            "ToolTimeoutError",
                            "TOOL_TIMEOUT",
                        ),
                        io::ErrorKind::Interrupted => ToolReply::failure(
                            format!("Tool {} was interrupted", call.name),
                            "ToolCancelledError",
                            "TOOL_CANCELLED",
                        ),
                        _ => ToolReply::failure(
                            error.to_string(),
                            "ToolExecutionError",
                            "TOOL_EXECUTION_FAILED",
                        ),
                    },
                }
            }))
            .await;
            Ok(replies)
        })
    }
}

async fn cancellable<T>(
    cancel: &Cancellation,
    operation: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    cancel.check()?;
    tokio::select! {
        result = operation => result,
        () = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "shared Cordis request cancelled")),
    }
}

impl Drop for SharedCordis {
    fn drop(&mut self) {
        self.runtime.block_on(self.worker.close());
    }
}

impl Drop for SharedSession<'_> {
    fn drop(&mut self) {
        if self.started.get() {
            let _ = self
                .host
                .runtime
                .block_on(self.host.worker.close_session(json!({"sessionId":self.id})));
        }
    }
}

fn decode_definitions(
    schemas: Value,
    requested: &[&str],
) -> io::Result<Vec<(ToolDefinition, Option<Duration>)>> {
    let Value::Array(schemas) = schemas else {
        return Err(invalid(
            "the shared tool executor did not return tool definitions",
        ));
    };
    if schemas.len() != requested.len() {
        return Err(invalid(
            "the shared tool executor returned an unexpected number of definitions",
        ));
    }
    schemas
        .into_iter()
        .zip(requested)
        .map(|(entry, &name)| {
            let schema = &entry["schema"];
            let Some(description) = schema["description"].as_str() else {
                return Err(invalid(
                    "the shared tool executor returned a definition without a description",
                ));
            };
            if schema["name"] != name || !schema["parameters"].is_object() {
                return Err(invalid(
                    "the shared tool executor returned a mismatched definition",
                ));
            }
            let deadline = if entry["timeoutMs"].is_null() {
                None
            } else {
                let ms = entry["timeoutMs"]
                    .as_f64()
                    .filter(|ms| *ms > 0.0)
                    .ok_or_else(|| invalid("shared Cordis returned an invalid tool deadline"))?;
                Some(
                    Duration::try_from_secs_f64(ms / 1000.0)
                        .map_err(|_| invalid("shared Cordis tool deadline is out of range"))?,
                )
            };
            Ok((
                ToolDefinition {
                    name: name.to_owned().into(),
                    description: description.to_owned(),
                    input_schema: schema["parameters"].clone(),
                },
                deadline,
            ))
        })
        .collect()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
