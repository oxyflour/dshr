use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use dshr_agent_core::{Cancellation, Model, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::{
    MCP_RESOURCE_TOOLS, McpSettings, ToolWorker, UpstreamMcp, profile::ProfilePlan,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp_native::NativeMcp;

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum McpSelection {
    Dsh,
    #[default]
    Auto,
    Rust,
}

enum McpBackend {
    Original(UpstreamMcp),
    Native(NativeMcp),
    Desktop(DesktopMcp),
}

type DesktopDispatch = dyn Fn(&DesktopMcpSession, &ToolCall, Option<&str>, &Value, &Cancellation) -> io::Result<Value>
    + Send
    + Sync;

pub struct DesktopMcpSession {
    pub id: String,
    pub root: String,
    pub workspace: PathBuf,
    pub parent: Option<String>,
    pub delegation_depth: Option<u64>,
}

impl DesktopMcpSession {
    pub(crate) fn resolve(session: &Session, signal: &Cancellation) -> io::Result<Self> {
        let is_child = session.header()["origin"] == "subagent";
        let root = if is_child {
            crate::subagent_control::delegated_root(session, signal)?
                .and_then(|log| log.header()["id"].as_str().map(str::to_owned))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "MCP child has no committed session tree",
                    )
                })?
        } else {
            session.id().to_owned()
        };
        Ok(Self {
            id: session.id().to_owned(),
            root,
            workspace: session.workspace().to_owned(),
            parent: session.header()["parentSession"]
                .as_str()
                .filter(|_| is_child)
                .map(str::to_owned),
            delegation_depth: session.header()["delegationDepth"]
                .as_u64()
                .filter(|depth| is_child && *depth > 0),
        })
    }
}

#[derive(Clone)]
pub struct DesktopMcp {
    definitions: Vec<(ToolDefinition, Value)>,
    pub(crate) instructions: Vec<String>,
    preset: Option<String>,
    dispatch: Arc<DesktopDispatch>,
}

impl DesktopMcp {
    pub fn new(
        definitions: Vec<(ToolDefinition, Value)>,
        instructions: Vec<String>,
        preset: Option<String>,
        dispatch: impl Fn(
            &DesktopMcpSession,
            &ToolCall,
            Option<&str>,
            &Value,
            &Cancellation,
        ) -> io::Result<Value>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            definitions,
            instructions,
            preset,
            dispatch: Arc::new(dispatch),
        }
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.definitions.iter().map(|(tool, _)| tool.name.as_ref())
    }

    pub(crate) fn restrict(mut self, allowed: &BTreeSet<String>) -> Option<Self> {
        self.definitions
            .retain(|(tool, _)| allowed.contains(tool.name.as_ref()));
        (!self.definitions.is_empty()).then_some(self)
    }

    pub(crate) fn matches_child_preset(&self, descriptor: &Value) -> bool {
        descriptor.get("agentPreset").is_none_or(|id| {
            id.as_str()
                .is_some_and(|id| self.preset.as_deref() == Some(id))
        })
    }

    pub(crate) fn program_definitions(&self) -> Vec<Value> {
        self.definitions
            .iter()
            .map(|(tool, output)| {
                json!({
                    "name": tool.name, "description": tool.description,
                    "parameters": tool.input_schema, "output": output,
                })
            })
            .collect()
    }

    pub(crate) fn dispatch(
        &self,
        session: &DesktopMcpSession,
        call: &ToolCall,
        root_call_id: Option<&str>,
        model: &Value,
        cancellation: &Cancellation,
    ) -> io::Result<Value> {
        cancellation.check()?;
        let result = (self.dispatch)(session, call, root_call_id, model, cancellation)?;
        cancellation.check()?;
        validate_desktop_content(&result)?;
        Ok(result)
    }
}

pub(crate) struct McpBridge<'a> {
    runtime: &'a tokio::runtime::Runtime,
    backend: McpBackend,
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
}

impl<'a> McpBridge<'a> {
    pub(crate) fn desktop(runtime: &'a tokio::runtime::Runtime, desktop: DesktopMcp) -> Self {
        Self {
            runtime,
            definitions: desktop
                .definitions
                .iter()
                .map(|(tool, _)| tool.clone())
                .collect(),
            instructions: desktop.instructions.clone(),
            backend: McpBackend::Desktop(desktop),
        }
    }

    pub(crate) fn open(
        runtime: &'a tokio::runtime::Runtime,
        worker: Option<&ToolWorker>,
        profile: &ProfilePlan,
        grants: &[&str],
        selection: McpSelection,
    ) -> io::Result<Self> {
        let settings = McpSettings::from_profile(profile, grants)?;
        let resources = grants
            .iter()
            .any(|grant| MCP_RESOURCE_TOOLS.contains(grant));
        let prepare_native = || NativeMcp::prepare(settings.server_configs(), grants);
        let native = match selection {
            McpSelection::Rust if resources && !settings.supports_native_resources() => {
                return Err(invalid(
                    "configured MCP resources require --mcp-backend dsh",
                ));
            }
            McpSelection::Rust => Some(prepare_native()?),
            McpSelection::Auto
                if (resources && settings.supports_automatic_native_resources())
                    || (!resources && settings.supports_native_toolchain()) =>
            {
                prepare_native().ok()
            }
            _ => None,
        };
        if let Some(config) = native
            && let Some((native, definitions, instructions)) = runtime.block_on(NativeMcp::open(
                config,
                grants,
                matches!(selection, McpSelection::Auto),
            ))?
        {
            return Ok(Self {
                runtime,
                backend: McpBackend::Native(native),
                definitions,
                instructions,
            });
        }
        let worker =
            worker.ok_or_else(|| invalid("MCP requires --dsh-install or profile dshInstall"))?;
        let (upstream, bundle) = runtime.block_on(UpstreamMcp::open(worker, settings))?;
        let definitions = bundle["schemas"]
            .as_array()
            .filter(|schema| schema.len() == grants.len())
            .ok_or_else(|| invalid("unexpected number of granted MCP definitions"))?;
        let definitions = grants
            .iter()
            .map(|&name| {
                let schema = definitions
                    .iter()
                    .find(|schema| schema["name"] == name)
                    .ok_or_else(|| invalid("missing granted MCP schema"))?;
                let description = schema["description"]
                    .as_str()
                    .ok_or_else(|| invalid("missing MCP tool description"))?
                    .to_owned();
                let input_schema = schema["parameters"]
                    .as_object()
                    .ok_or_else(|| invalid("invalid MCP input schema"))?
                    .clone();
                Ok(ToolDefinition {
                    name: name.to_owned().into(),
                    description,
                    input_schema: Value::Object(input_schema),
                })
            })
            .collect::<io::Result<_>>()?;
        let instructions = serde_json::from_value(bundle["instructions"].clone())?;
        Ok(Self {
            runtime,
            backend: McpBackend::Original(upstream),
            definitions,
            instructions,
        })
    }

    pub(crate) fn execute(
        &self,
        model: &dyn Model,
        session: &Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        let upstream = match &self.backend {
            McpBackend::Original(upstream) => upstream,
            McpBackend::Native(native) => {
                return self.runtime.block_on(native.execute(call, cancellation));
            }
            McpBackend::Desktop(desktop) => {
                let result = desktop.dispatch(
                    &DesktopMcpSession::resolve(session, cancellation)?,
                    call,
                    None,
                    &json!({"provider": model.provider(), "model": model.name()}),
                    cancellation,
                )?;
                return crate::plugins_cli::decode_projected_tool_reply(result);
            }
        };
        let request = json!({"id": session.id(), "workspace": session.workspace(),
            "callId": call.id, "name": call.name, "arguments": call.arguments });
        let result = self
            .runtime
            .block_on(upstream.execute(request, || cancellation.is_cancelled()));
        cancellation.check()?;
        crate::plugins_cli::decode_tool_reply(result?, &call.name)
    }

    pub(crate) fn close(&self) -> io::Result<()> {
        match &self.backend {
            McpBackend::Original(upstream) => self.runtime.block_on(upstream.close()),
            McpBackend::Native(native) => self.runtime.block_on(native.close()),
            McpBackend::Desktop(_) => Ok(()),
        }
    }
}

fn validate_desktop_content(result: &Value) -> io::Result<()> {
    let blocks = result["content"]
        .as_array()
        .ok_or_else(|| invalid("missing Desktop MCP content"))?;
    for block in blocks {
        let valid = match block["type"].as_str() {
            Some("text") => block["text"].is_string(),
            Some("image") if result["isError"] == false => {
                let image = &block["attachment"];
                matches!(
                    image["mediaType"].as_str(),
                    Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
                ) && ["bytes", "width", "height"]
                    .iter()
                    .all(|key| image[*key].as_u64().is_some_and(|n| n > 0))
                    && image["attachmentId"]
                        .as_str()
                        .and_then(|id| id.strip_prefix("sha256:"))
                        .is_some_and(|digest| {
                            digest.len() == 64
                                && digest
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        })
            }
            _ => false,
        };
        if !valid {
            return Err(invalid("invalid Desktop MCP content projection"));
        }
    }
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
