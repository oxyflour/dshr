use std::io;

use dshr_agent_core::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};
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
}

pub(crate) struct McpBridge<'a> {
    runtime: &'a tokio::runtime::Runtime,
    backend: McpBackend,
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
}

impl<'a> McpBridge<'a> {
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
        session: &Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        let McpBackend::Original(upstream) = &self.backend else {
            let McpBackend::Native(native) = &self.backend else {
                unreachable!()
            };
            return self.runtime.block_on(native.execute(call, cancellation));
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
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
