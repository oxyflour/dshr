use std::{
    io::{self, Write},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Executor, ToolWorker, checkpoint, profile::DSH_VERSION, tools::locked_packages_present,
};

#[derive(Deserialize)]
struct ProgramSurface {
    version: String,
    schemas: Value,
    only: String,
    prefix: String,
    between: String,
    suffix: String,
    bindings: std::collections::BTreeMap<String, ProgramBinding>,
}

#[derive(Deserialize)]
struct ProgramBinding {
    args: String,
    outputs: String,
}

pub struct UpstreamTeam {
    executor: Arc<Executor>,
    generation: u64,
}

impl UpstreamTeam {
    pub fn pinned_program_surface(
        worker: &ToolWorker,
        settings: &Value,
        grants: &[String],
    ) -> io::Result<Option<Value>> {
        if settings["program"] != true
            || ["teamTools", "controlTools", "workflow"]
                .iter()
                .any(|&key| settings[key] != false)
            || [
                "subagent",
                "subprocess",
                "sandbox",
                "ptc-runtime",
                "tool-executor-ptc",
                "tool-executor-native",
            ]
            .iter()
            .any(|&key| !settings[key].is_null() && settings[key] != json!({}))
        {
            return Ok(None);
        }
        let files = settings["programFiles"].is_object();
        if settings["programFiles"]["read"] == true && settings["programFiles"]["readLimit"] != 2000
        {
            return Ok(None);
        }
        let mut packages = vec![
            "@deepseek-ai/dsh-session",
            "@deepseek-ai/dsh-session-projection",
            "@deepseek-ai/dsh-agent",
            "@deepseek-ai/dsh-system-prompt",
            "@deepseek-ai/dsh-fs-local",
            "@deepseek-ai/dsh-working-directory",
            "@deepseek-ai/dsh-session-persistence-jsonl",
            "@deepseek-ai/dsh-session-query-sqlite",
            "@deepseek-ai/dsh-subagent",
            "@deepseek-ai/dsh-tools",
            "@deepseek-ai/dsh-tool-executor-native",
            "@deepseek-ai/dsh-subprocess-local",
            "@deepseek-ai/dsh-sandbox-local",
            "@deepseek-ai/dsh-ptc-runtime-node",
            "@deepseek-ai/dsh-tool-executor-ptc",
        ];
        if files {
            packages.push("@deepseek-ai/dsh-tool-fs");
        }
        if !locked_packages_present(worker.installation(), packages) {
            return Ok(None);
        }
        let surface: ProgramSurface =
            serde_json::from_str(include_str!("ptc-program-surface.json"))?;
        if surface.version != DSH_VERSION {
            return Err(invalid("invalid locked DSH program surface version"));
        }
        if grants
            .iter()
            .any(|name| name != "run_code" && (!files || !surface.bindings.contains_key(name)))
        {
            return Ok(None);
        }
        let bindings = surface
            .bindings
            .iter()
            .filter(|(name, _)| grants.contains(name))
            .map(|(_, binding)| binding)
            .collect::<Vec<_>>();
        let render = |part: fn(&ProgramBinding) -> &str| {
            if bindings.is_empty() {
                String::new()
            } else {
                format!(
                    "\n{}\n",
                    bindings
                        .iter()
                        .map(|binding| part(binding))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            }
        };
        let sdk = format!(
            "{}{}{}{}{}",
            surface.prefix,
            render(|b| &b.args),
            surface.between,
            render(|b| &b.outputs),
            surface.suffix
        );
        Ok(Some(
            json!({ "schemas": surface.schemas, "instructions": [surface.only, sdk] }),
        ))
    }

    pub fn measure_program_startup() -> bool {
        std::env::var_os("DSHR_BENCH_PTC_STARTUP").as_deref() == Some("1".as_ref())
    }

    pub async fn open(worker: &ToolWorker, settings: Value) -> io::Result<Self> {
        let measure = settings["program"] == true && Self::measure_program_startup();
        let started = measure.then(Instant::now);
        let executor = worker.connect().await?;
        let connected = started.map(|start| start.elapsed().as_secs_f64() * 1000.0);
        let workflow = (settings["workflow"] == true).then_some(include_str!("workflow-child.mjs"));
        let files = settings["programFiles"]
            .is_object()
            .then_some(include_str!("files.mjs"));
        let answer = executor
            .request_payload(
                "team/open",
                json!({ "adapter": concat!(include_str!("web-transport.mjs"), "\n", include_str!("team.mjs")), "workflow": workflow, "files": files,
                    "settings": settings, "benchmark": measure }),
                None,
            )
            .await?;
        let generation = answer["generation"]
            .as_u64()
            .ok_or_else(|| invalid("missing Team tool generation"))?;
        if let Some(start) = started {
            let _ = writeln!(
                io::stderr().lock(),
                "DSHR_PTC_OPEN {}",
                json!({ "connectMs": connected, "totalMs": start.elapsed().as_secs_f64() * 1000.0,
                    "node": answer["benchmark"] })
            );
        }
        Ok(Self {
            executor,
            generation,
        })
    }

    pub async fn describe(
        &self,
        args: Value,
        persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
    ) -> io::Result<Value> {
        self.call("team/describe", args, persist).await
    }

    pub async fn close(&self) -> io::Result<()> {
        self.executor
            .request("team/close", json!({ "generation": self.generation }))
            .await?;
        Ok(())
    }

    pub async fn execute(
        &self,
        args: Value,
        persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
    ) -> io::Result<Value> {
        self.call("team/execute", args, persist).await
    }

    pub async fn scoped_execution(
        &self,
        mut args: Value,
        mut callback: impl FnMut(&str, Value) -> io::Result<Value>,
    ) -> io::Result<Value> {
        let session = args["header"]["id"].clone();
        let call_id = args["callId"].clone();
        let human_wait = args["name"] == "ask_user_question";
        args["generation"] = json!(self.generation);
        let mut scoped = |operation: &str, packet: Value| {
            if packet["session"] != session
                || packet["generation"] != self.generation
                || operation != "session/flush" && packet["callId"] != call_id
            {
                return Err(invalid(
                    "program callback is outside the active session and call",
                ));
            }
            callback(operation, packet)
        };
        let reply = self
            .executor
            .request_on_caller(
                "team/execute",
                args,
                &mut scoped,
                (!human_wait).then_some(Duration::from_secs(600)),
            )
            .await?;
        if reply["callId"] != call_id {
            self.executor.stop().await;
            return Err(invalid("program reply is outside the active call"));
        }
        Ok(reply)
    }

    pub async fn wait(
        &self,
        mut args: Value,
        window: Duration,
        mut wait_for_input: impl FnMut() -> io::Result<Vec<String>> + Send,
    ) -> io::Result<Value> {
        let session = args["header"]["id"].clone();
        let start = args["events"].as_array().map(Vec::len).unwrap_or_default() as u64;
        let call_id = args["callId"].clone();
        args["generation"] = json!(self.generation);
        args["watchInbox"] = json!(true);
        let mut used = false;
        let mut callback = |method: &str, packet: Value| {
            if used
                || method != "agent/inbox/wait"
                || packet["session"] != session
                || packet["generation"] != self.generation
                || packet["callId"] != call_id
            {
                return Err(invalid("unexpected callback during wait_agent"));
            }
            used = true;
            Ok(json!({"ids":wait_for_input()?}))
        };
        let reply = self
            .executor
            .request_payload_with_timeout(
                "team/execute",
                args,
                Some(&mut callback),
                window + Duration::from_secs(8),
            )
            .await?;
        if !used || reply["nextSeq"].as_u64() != Some(start) || reply["callId"] != call_id {
            self.executor.stop().await;
            return Err(invalid("wait_agent result disagrees with the active call"));
        }
        Ok(reply)
    }

    pub async fn control(
        &self,
        mut args: Value,
        method: &str,
        mut dispatch: impl FnMut(Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        let session = args["header"]["id"].clone();
        let start = args["events"].as_array().map(Vec::len).unwrap_or_default() as u64;
        let call_id = args["callId"].clone();
        args["generation"] = json!(self.generation);
        let mut used = false;
        let mut callback = |operation: &str, packet: Value| {
            if used
                || operation != method
                || packet["session"] != session
                || packet["generation"] != self.generation
                || packet["callId"] != call_id
            {
                return Err(invalid("unexpected subagent control callback"));
            }
            used = true;
            dispatch(packet)
        };
        let reply = self
            .executor
            .request_payload_with_timeout(
                "team/execute",
                args,
                Some(&mut callback),
                Duration::from_secs(16),
            )
            .await?;
        if reply["nextSeq"].as_u64() != Some(start)
            || reply["callId"] != call_id
            || (!used && reply["result"]["isError"] != true)
        {
            self.executor.stop().await;
            return Err(invalid(
                "subagent control result disagrees with the active call",
            ));
        }
        Ok(reply)
    }

    async fn call(
        &self,
        operation: &str,
        args: Value,
        persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
    ) -> io::Result<Value> {
        let start = args["events"].as_array().map(Vec::len).unwrap_or_default();
        let call_id = args.get("callId").cloned();
        let (reply, wrote) =
            checkpoint(&self.executor, self.generation, operation, args, 1, persist).await?;
        if reply["nextSeq"].as_u64() != Some(start as u64 + u64::from(wrote))
            || call_id.is_some_and(|id| reply["callId"] != id)
        {
            self.executor.stop().await;
            return Err(invalid(
                "Team result disagrees with the active call or checkpoint",
            ));
        }
        Ok(reply)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
