use std::collections::HashSet;
use std::io;
use std::sync::Arc;

use dshr_agent_core::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::{ToolWorker, UpstreamWeb, WebSettings};
use serde_json::{Value, json};

use crate::web_native::NativeWeb;

#[derive(Clone, Copy, Default)]
pub(crate) enum WebSelection {
    #[default]
    Auto,
    Rust,
    Dsh,
}

pub(crate) struct WebBridge<'a> {
    runtime: &'a tokio::runtime::Runtime,
    backend: WebBackend,
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
}

enum WebBackend {
    Dsh(UpstreamWeb),
    Rust(NativeWeb, Arc<ToolWorker>),
}

impl<'a> WebBridge<'a> {
    pub(crate) fn open(
        runtime: &'a tokio::runtime::Runtime,
        worker: Arc<ToolWorker>,
        settings: WebSettings,
        grants: &[&str],
        selection: WebSelection,
    ) -> io::Result<Self> {
        let native = match selection {
            WebSelection::Dsh => None,
            WebSelection::Auto => settings.native_http_bundle(&worker),
            WebSelection::Rust => Some(settings.native_http_bundle(&worker).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--web-fetch-backend rust requires the standard HTTP provider, only the web_fetch Web grant, and a locked DSH installation",
                )
            })?),
        };
        let (backend, bundle) = if let Some((bundle, tool_timeout)) = native {
            (
                WebBackend::Rust(NativeWeb::new(tool_timeout), worker),
                bundle,
            )
        } else {
            let (upstream, bundle) = runtime.block_on(UpstreamWeb::open(worker, settings))?;
            (WebBackend::Dsh(upstream), bundle)
        };
        let mut seen = HashSet::new();
        let definitions = bundle["schemas"]
            .as_array()
            .ok_or_else(|| invalid("missing Web tool definitions"))?
            .iter()
            .map(|schema| {
                let name = schema["name"]
                    .as_str()
                    .filter(|name| grants.contains(name) && seen.insert(*name))
                    .ok_or_else(|| invalid("Web tool definition is outside the grant"))?;
                let description = schema["description"]
                    .as_str()
                    .ok_or_else(|| invalid("missing Web tool description"))?;
                let parameters = schema["parameters"]
                    .as_object()
                    .ok_or_else(|| invalid("missing Web tool parameters"))?;
                Ok(ToolDefinition {
                    name: name.to_owned().into(),
                    description: description.to_owned(),
                    input_schema: Value::Object(parameters.clone()),
                })
            })
            .collect::<io::Result<_>>()?;
        let instructions = serde_json::from_value(bundle["instructions"].clone())?;
        Ok(Self {
            runtime,
            backend,
            definitions,
            instructions,
        })
    }

    pub(crate) fn execute(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        let upstream = match &self.backend {
            WebBackend::Rust(client, worker) => {
                return self
                    .runtime
                    .block_on(client.execute(worker, call, cancellation));
            }
            WebBackend::Dsh(upstream) => upstream,
        };
        let question = session
            .events()
            .iter()
            .rev()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            })
            .map(|event| &event["data"]);
        let request = json!({"id": session.id(), "workspace": session.workspace(),
            "callId": call.id, "name": call.name, "arguments": call.arguments, "question": question});
        let result =
            self.runtime
                .block_on(upstream.execute(request, &mut |op, data: Value| match op {
                    "web/cancel" if data.is_null() => Ok(json!(cancellation.is_cancelled())),
                    "web/audit" if data["id"] == session.id() && data["callId"] == call.id => {
                        cancellation.check()?;
                        let mut data = data;
                        session.record_web_search_request(&call.id, data["audit"].take())?;
                        Ok(json!(true))
                    }
                    _ => Err(invalid("invalid Web tool callback")),
                }));
        cancellation.check()?;
        crate::plugins_cli::decode_tool_reply(result?, &call.name)
    }

    pub(crate) fn close(&self) -> io::Result<()> {
        match &self.backend {
            WebBackend::Dsh(upstream) => self.runtime.block_on(upstream.close()),
            WebBackend::Rust(..) => Ok(()),
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
