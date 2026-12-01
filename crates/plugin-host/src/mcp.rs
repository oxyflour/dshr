use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::profile::ProfilePlan;
use crate::tools::{literal_config, native_tool_mounts, standard_tool_packages};
use crate::{Executor, ToolWorker};

const CLIENT: &str = "@deepseek-ai/dsh-mcp-client";
const RESOURCES: &str = "@deepseek-ai/dsh-mcp-resources";
const ADAPTER: &str = include_str!("mcp.mjs");

pub const MCP_RESOURCE_TOOLS: [&str; 3] = [
    "list_mcp_resources",
    "list_mcp_resource_templates",
    "read_mcp_resource",
];

pub fn is_mcp_tool(name: &str) -> bool {
    MCP_RESOURCE_TOOLS.contains(&name)
        || (name.starts_with("mcp__")
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
}

pub struct McpSettings {
    settings: Value,
    standard_toolchain: bool,
    startup: Duration,
    call: Duration,
    cleanup: Duration,
}

impl McpSettings {
    pub fn supports_native_toolchain(&self) -> bool {
        self.standard_toolchain
    }

    pub fn supports_native_resources(&self) -> bool {
        self.standard_toolchain && self.settings["resourceConfig"].is_null()
    }

    pub fn supports_automatic_native_resources(&self) -> bool {
        self.supports_native_resources()
            && matches!(self.server_configs(), [server] if server["failOnStartupError"] == true)
    }

    pub fn server_configs(&self) -> &[Value] {
        self.settings["servers"]
            .as_array()
            .expect("validated MCP servers")
    }

    pub fn from_profile(profile: &ProfilePlan, tools: &[&str]) -> io::Result<Self> {
        let resources = tools.iter().any(|name| MCP_RESOURCE_TOOLS.contains(name));
        let mut matches = vec![0; tools.len()];
        let mut servers = Vec::new();
        let mut startup = 0;
        let mut call = 0;
        let mut cleanup = 0;
        for entry in &profile.entries {
            if entry["name"] != CLIENT || entry["disabled"] == true {
                continue;
            }
            let name = entry["config"]["serverName"].as_str().unwrap_or_default();
            let prefix = format!("mcp__{name}__");
            let mut selected = resources;
            for (index, tool) in tools.iter().enumerate() {
                if tool.starts_with(&prefix) {
                    matches[index] += 1;
                    selected = true;
                }
            }
            if !selected {
                continue;
            }
            let id = entry["id"]
                .as_str()
                .ok_or_else(|| invalid("MCP entry requires a profile ID"))?;
            let mut config = literal_config(profile, id, CLIENT)?.clone();
            if config["expandTemplates"] == true {
                return Err(invalid(format!(
                    "{id} requires the original credential services for expandTemplates"
                )));
            }
            if !config["serverName"].is_string()
                || !matches!(
                    config["transport"].as_str(),
                    Some("stdio" | "streamable-http")
                )
            {
                return Err(invalid(format!(
                    "{id} requires a literal MCP serverName and transport"
                )));
            }
            let startup_ms = milliseconds(&config, "startupTimeoutMs", 30_000)?;
            let close_ms = 2 * milliseconds(&config, "closeTimeoutMs", 5_000)?;
            startup = startup.max(startup_ms.saturating_add(close_ms));
            call = call.max(milliseconds(&config, "toolCallTimeoutMs", 60_000)?);
            cleanup = cleanup.max(close_ms);
            if config.get("startupTimeoutMs").is_none() {
                config["startupTimeoutMs"] = json!(startup_ms);
            }
            servers.push(config);
        }
        for (tool, count) in tools.iter().zip(matches) {
            if !MCP_RESOURCE_TOOLS.contains(tool) && count != 1 {
                return Err(invalid(format!(
                    "{tool} must match one enabled mcp-client in the DSH profile"
                )));
            }
        }
        if servers.is_empty() {
            return Err(invalid(
                "MCP tools require an enabled mcp-client in the DSH profile",
            ));
        }
        let resource_config = resources
            .then(|| literal_config(profile, "mcp-resources", RESOURCES))
            .transpose()?;
        let shared = native_tool_mounts(Some(profile))?;
        Ok(Self {
            standard_toolchain: standard_tool_packages(&shared).is_some(),
            settings: json!({"shared": shared, "servers": servers, "tools": tools,
                "resources": resources, "resourceConfig": resource_config}),
            startup: Duration::from_millis(startup + 8_000),
            call: Duration::from_millis(call + 8_000),
            cleanup: Duration::from_millis(cleanup + 8_000),
        })
    }
}

pub struct UpstreamMcp {
    executor: Arc<Executor>,
    call: Duration,
    cleanup: Duration,
}

impl UpstreamMcp {
    pub async fn open(worker: &ToolWorker, settings: McpSettings) -> io::Result<(Self, Value)> {
        let measure = std::env::var_os("DSHR_BENCH_MCP_STARTUP").as_deref() == Some("1".as_ref());
        let started = measure.then(Instant::now);
        let executor = worker.connect().await?;
        let connected = started.map(|time| time.elapsed().as_secs_f64() * 1000.0);
        let mut result = executor
            .request_adapter(
                "mcp/open",
                "mcp/page",
                json!({"adapter": ADAPTER, "settings": settings.settings, "measureStartup": measure}),
                None,
                settings.startup,
            )
            .await?;
        if let Some(started) = started {
            use std::io::Write as _;
            let _ = writeln!(
                io::stderr().lock(),
                "DSHR_MCP_STARTUP {}",
                json!({"connectMs":connected, "totalMs":started.elapsed().as_secs_f64() * 1000.0,
                    "node":result["benchmark"].take()}),
            );
        }
        Ok((
            Self {
                executor,
                call: settings.call,
                cleanup: settings.cleanup,
            },
            result,
        ))
    }

    pub async fn execute(
        &self,
        payload: Value,
        cancelled: impl Fn() -> bool + Send,
    ) -> io::Result<Value> {
        let mut poll = move |operation: &str, args: Value| {
            if operation != "mcp/cancel" || !args.is_null() {
                return Err(invalid("unexpected callback from MCP tool"));
            }
            Ok(json!(cancelled()))
        };
        self.executor
            .request_adapter(
                "mcp/execute",
                "mcp/page",
                payload,
                Some(&mut poll),
                self.call,
            )
            .await
    }

    pub async fn close(&self) -> io::Result<()> {
        self.executor
            .request_adapter("mcp/close", "mcp/page", Value::Null, None, self.cleanup)
            .await
            .map(|_| ())
    }
}

fn milliseconds(config: &Value, field: &str, default: u64) -> io::Result<u64> {
    config.get(field).map_or(Ok(default), |value| {
        value
            .as_f64()
            .filter(|ms| *ms > 0.0 && *ms <= f64::from(i32::MAX))
            .map(|ms| ms.ceil() as u64)
            .ok_or_else(|| invalid(format!("invalid MCP timeout {field}")))
    })
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
