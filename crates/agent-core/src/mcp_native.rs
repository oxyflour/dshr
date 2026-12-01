use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use dshr_agent_core::{Cancellation, ToolCall, ToolDefinition, ToolReply};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientCapabilities, ClientConfig, ClientRequest,
    Implementation, ProtocolVersion, ResourceUpdatedNotificationParam, ServerResult,
};
use rmcp::service::{
    ClientInitializeError, ClientLifecycleMode, ClientServiceExt, NotificationContext,
    PeerRequestOptions, RoleClient, RunningService, ServiceError,
};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::mcp_catalog::{CatalogHttp, CatalogTasks, is_resource_request};
use crate::mcp_stdio::StdioConfig;

#[path = "mcp_resources.rs"]
mod resources;
use resources::{ResourceCache, ResourceOperation};

macro_rules! measure_mcp {
    ($phase:ident, $expression:expr) => {{
        #[cfg(feature = "agent-phase-timings")]
        let _timer =
            dshr_agent_core::diagnostics::mcp_timer(dshr_agent_core::diagnostics::McpPhase::$phase);
        $expression
    }};
}

type Client = RunningService<RoleClient, Handler>;

pub(crate) struct NativeMcp {
    connections: Mutex<Vec<Connection>>,
    tools: HashMap<String, AdmittedTool>,
    resource_servers: BTreeMap<String, usize>,
    resource_grants: HashMap<String, ResourceOperation>,
}

struct Connection {
    client: Client,
    changed: Arc<AtomicBool>,
    call_timeout: Duration,
    close_timeout: Duration,
    child: Option<Child>,
    catalog: CatalogTasks,
    resources: ResourceCache,
}

struct AdmittedTool {
    connection: usize,
    raw_name: String,
    input: jsonschema::Validator,
    output: Option<jsonschema::Validator>,
    task_required: bool,
}

#[derive(Clone)]
struct Handler {
    changed: Arc<AtomicBool>,
    protocol_version: ProtocolVersion,
    resources: ResourceCache,
}

impl ClientHandler for Handler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("dsh-mcp-client", "0.0.1"),
        )
        .with_protocol_version(self.protocol_version.clone())
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.changed.store(true, Ordering::Release);
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.resources.invalidate_lists();
    }

    async fn on_resource_updated(
        &self,
        params: ResourceUpdatedNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.resources.invalidate_read(&params.uri);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ServerConfig {
    server_name: String,
    transport: String,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    command: Option<PathBuf>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    startup_timeout_ms: f64,
    tool_call_timeout_ms: Option<f64>,
    close_timeout_ms: Option<f64>,
    max_instruction_bytes: Option<usize>,
    #[serde(default)]
    expand_templates: bool,
    #[serde(rename = "failOnStartupError")]
    _fail_on_startup_error: Option<bool>,
    reconnect: Value,
}

pub(crate) struct PreparedServer {
    server_name: String,
    transport: PreparedTransport,
    startup: Duration,
    call_timeout: Duration,
    close_timeout: Duration,
    max_instruction_bytes: usize,
}

enum PreparedTransport {
    Http {
        endpoint: reqwest::Url,
        headers: HashMap<HeaderName, HeaderValue>,
    },
    Stdio(StdioConfig),
}

impl NativeMcp {
    /// Validate all selected servers before starting any transport.
    pub(crate) fn prepare(servers: &[Value], grants: &[&str]) -> io::Result<Vec<PreparedServer>> {
        if grants.iter().any(|grant| {
            !grant.starts_with("mcp__") && ResourceOperation::from_name(grant).is_none()
        }) {
            return Err(invalid("unrecognized MCP grant"));
        }
        servers.iter().map(ServerConfig::prepare).collect()
    }

    pub(crate) async fn open(
        configs: Vec<PreparedServer>,
        grants: &[&str],
        automatic: bool,
    ) -> io::Result<Option<(Self, Vec<ToolDefinition>, Vec<String>)>> {
        let mut connections = Vec::new();
        let mut tools = HashMap::new();
        let mut definitions = HashMap::new();
        let mut instructions = Vec::new();
        let resource_grants = grants
            .iter()
            .filter_map(|&name| {
                let operation = ResourceOperation::from_name(name)?;
                definitions.insert(name.to_owned(), operation.definition(name));
                Some((name.to_owned(), operation))
            })
            .collect::<HashMap<_, _>>();
        let mut resource_servers = BTreeMap::new();
        let result = async {
            for mut config in configs {
                let connection_index = connections.len();
                if !resource_grants.is_empty()
                    && resource_servers
                        .insert(config.server_name.clone(), connection_index)
                        .is_some()
                {
                    return Err(invalid("duplicate MCP resource server name"));
                }
                let deadline = Instant::now() + config.startup;
                let redirected = Arc::new(AtomicBool::new(false));
                let tasks = CatalogTasks::new();
                let startup = config
                    .connect(redirected.clone(), tasks.clone(), deadline, automatic)
                    .await;
                let can_fallback = || automatic && redirected.load(Ordering::Acquire);
                let connection = match startup {
                    Ok(Some(started)) => started,
                    Ok(None) => return Ok(None),
                    Err(_) if can_fallback() => return Ok(None),
                    Err(error) => return Err(error),
                };
                connections.push(connection);
                let connection = &connections[connection_index];
                let info = connection.client.peer_info();
                if automatic
                    && !resource_grants.is_empty()
                    && !info.as_ref().is_some_and(|info| {
                        info.protocol_version == ProtocolVersion::V_2025_11_25
                            && info
                                .capabilities
                                .tools
                                .as_ref()
                                .and_then(|tools| tools.list_changed)
                                != Some(true)
                    })
                {
                    return Ok(None);
                }
                let catalog = match measure_mcp!(
                    Catalog,
                    timeout_at(deadline, connection.client.list_all_tools()).await
                ) {
                    Ok(Ok(catalog)) => catalog,
                    _ if can_fallback() => return Ok(None),
                    Ok(Err(_)) => return Err(invalid("MCP tool discovery failed")),
                    Err(_) => return Err(startup_timeout()),
                };
                let required_tasks = tasks.finish();
                if let Some(text) = info
                    .as_ref()
                    .and_then(|info| info.instructions.as_deref())
                    .map(str::trim_end)
                    .filter(|text| !text.is_empty())
                {
                    let section = format!("### MCP server: {}\n\n{text}", config.server_name);
                    if section.len() > config.max_instruction_bytes {
                        return Err(invalid(
                            "MCP server instructions exceed maxInstructionBytes",
                        ));
                    }
                    instructions.push(section);
                }
                let mut names = HashSet::new();
                for tool in catalog {
                    let public = public_name(&config.server_name, &tool.name);
                    if !names.insert(public.clone()) || tools.contains_key(&public) {
                        return Err(invalid("MCP server listed a duplicate tool"));
                    }
                    if !grants.contains(&public.as_str()) {
                        continue;
                    }
                    let schema = Value::Object((*tool.input_schema).clone());
                    let input = measure_mcp!(SchemaValidation, jsonschema::validator_for(&schema))
                        .map_err(|_| invalid("invalid MCP input schema"))?;
                    let output = tool
                        .output_schema
                        .as_ref()
                        .map(|schema| jsonschema::validator_for(&Value::Object((**schema).clone())))
                        .transpose()
                        .map_err(|_| invalid("invalid MCP output schema"))?;
                    let task_required = required_tasks.contains(tool.name.as_ref());
                    definitions.insert(
                        public.clone(),
                        ToolDefinition {
                            name: public.clone().into(),
                            description: tool
                                .description
                                .clone()
                                .map(|text| text.into_owned())
                                .unwrap_or_default(),
                            input_schema: schema,
                        },
                    );
                    tools.insert(
                        public,
                        AdmittedTool {
                            connection: connection_index,
                            raw_name: tool.name.into_owned(),
                            input,
                            output,
                            task_required,
                        },
                    );
                }
            }
            if !resource_servers.is_empty() {
                instructions.insert(0, resources::instructions(resource_servers.keys()));
            }
            grants
                .iter()
                .map(|&name| {
                    definitions.remove(name).ok_or_else(|| {
                        invalid(format!(
                            "configured MCP service did not publish the granted tool {name}"
                        ))
                    })
                })
                .collect::<io::Result<Vec<_>>>()
                .map(Some)
        }
        .await;
        match result {
            Ok(Some(definitions)) => Ok(Some((
                Self {
                    connections: Mutex::new(connections),
                    tools,
                    resource_servers,
                    resource_grants,
                },
                definitions,
                instructions,
            ))),
            Ok(None) => {
                close_connections(connections).await?;
                Ok(None)
            }
            Err(error) => {
                let _ = close_connections(connections).await;
                Err(error)
            }
        }
    }

    pub(crate) async fn execute(
        &self,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        if let Some(operation) = self.resource_grants.get(&call.name) {
            return match operation.arguments(&call.arguments) {
                Ok((server, request)) => {
                    let Some(&index) = self.resource_servers.get(&server) else {
                        return Ok(execution_error(format!(
                            "MCP resource server \"{server}\" is unavailable in this agent's scope"
                        )));
                    };
                    let connections = self.connections.lock().await;
                    let connection = connections
                        .get(index)
                        .ok_or_else(|| invalid("MCP connection is closed"))?;
                    request.execute(&server, connection, cancellation).await
                }
                Err(reply) => Ok(reply),
            };
        }
        let tool = self
            .tools
            .get(&call.name)
            .ok_or_else(|| invalid("MCP tool is outside its grant"))?;
        let arguments: Value = match serde_json::from_str(&call.arguments) {
            Ok(arguments) => arguments,
            Err(_) => return Ok(arguments_error()),
        };
        let Some(map) = arguments
            .as_object()
            .filter(|_| tool.input.is_valid(&arguments))
        else {
            return Ok(arguments_error());
        };
        if tool.task_required {
            return Ok(execution_error(format!(
                "Tool \"{}\" requires task-based execution, which this bridge does not support",
                tool.raw_name
            )));
        }
        let connections = self.connections.lock().await;
        let connection = connections
            .get(tool.connection)
            .ok_or_else(|| invalid("MCP connection is closed"))?;
        if connection.changed.load(Ordering::Acquire) {
            return Ok(execution_error(
                "MCP tool definition changed; reopen the CLI to rediscover it",
            ));
        }
        let command = CallToolRequest::new(
            CallToolRequestParams::new(tool.raw_name.clone()).with_arguments(map.clone()),
        );
        let result = match connection
            .request(command.into(), cancellation, "MCP tool call")
            .await?
        {
            Ok((ServerResult::CallToolResult(result), _)) => result,
            Ok(_) => return Ok(execution_error("MCP tool call failed")),
            Err(reply) => return Ok(reply),
        };
        let result = serde_json::to_value(result)?;
        let failed = result["isError"] == true;
        let text = render_content(&result["content"], &tool.raw_name, failed);
        if failed {
            return Ok(execution_error(text));
        }
        if tool.output.as_ref().is_some_and(|schema| {
            result
                .get("structuredContent")
                .is_none_or(|value| !schema.is_valid(value))
        }) {
            return Ok(execution_error(
                "MCP tool returned invalid structuredContent",
            ));
        }
        Ok(ToolReply::text(text, None))
    }

    pub(crate) async fn close(&self) -> io::Result<()> {
        let connections = std::mem::take(&mut *self.connections.lock().await);
        close_connections(connections).await
    }
}

impl Connection {
    async fn request(
        &self,
        request: ClientRequest,
        cancellation: &Cancellation,
        operation: &str,
    ) -> io::Result<Result<(ServerResult, Option<Box<RawValue>>), ToolReply>> {
        cancellation.check()?;
        let capture = is_resource_request(&request).then(|| self.catalog.capture_resource());
        let mut handle = match self
            .client
            .send_cancellable_request(request, PeerRequestOptions::no_options())
            .await
        {
            Ok(handle) => handle,
            Err(_) => return Ok(Err(execution_error(format!("{operation} could not start")))),
        };
        tokio::select! {
            response = &mut handle.rx => match response {
                Ok(Ok(result)) => Ok(Ok((result, capture.as_ref().and_then(|capture| capture.take(&handle.id))))),
                Ok(Err(ServiceError::McpError(error))) if capture.is_some() => {
                    Ok(Err(execution_error(error.message)))
                }
                _ => Ok(Err(execution_error(format!("{operation} failed")))),
            },
            _ = wait_for_cancel(cancellation) => {
                let reason = format!("{} cancelled", operation.trim_end_matches(" call"));
                let _ = timeout(self.close_timeout, handle.cancel(Some(reason))).await;
                cancellation.check()?;
                unreachable!("cancellation only resolves when requested");
            }
            _ = sleep(self.call_timeout) => {
                let _ = timeout(self.close_timeout, handle.cancel(Some(format!("{operation} timed out")))).await;
                Ok(Err(execution_error(format!("{operation} timed out"))))
            }
        }
    }
}

impl ServerConfig {
    fn prepare(value: &Value) -> io::Result<PreparedServer> {
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|_| invalid("native MCP requires a literal server configuration"))?;
        if config.expand_templates || config.reconnect != serde_json::json!({"enabled":false}) {
            return Err(invalid(
                "native MCP requires static credentials and reconnect.enabled: false",
            ));
        }
        if config.server_name.is_empty()
            || config.server_name.len() > 32
            || !config.server_name.bytes().all(name_byte)
            || config.max_instruction_bytes == Some(0)
        {
            return Err(invalid("invalid MCP server namespace or instruction limit"));
        }
        let transport = match config.transport.as_str() {
            "streamable-http"
                if ["command", "args", "env", "cwd"]
                    .iter()
                    .all(|key| value.get(key).is_none()) =>
            {
                prepare_http(config.url.as_deref(), config.headers)?
            }
            "stdio" if value.get("url").is_none() && value.get("headers").is_none() => {
                let stdio = StdioConfig {
                    command: config
                        .command
                        .ok_or_else(|| invalid("MCP stdio requires a command"))?,
                    args: config.args,
                    env: config.env,
                    cwd: config.cwd.filter(|cwd| !cwd.as_os_str().is_empty()),
                };
                stdio.validate()?;
                PreparedTransport::Stdio(stdio)
            }
            _ => {
                return Err(invalid("native MCP requires Streamable HTTP or stdio"));
            }
        };
        Ok(PreparedServer {
            server_name: config.server_name,
            transport,
            startup: duration(config.startup_timeout_ms)?,
            call_timeout: duration(config.tool_call_timeout_ms.unwrap_or(60_000.0))?,
            close_timeout: duration(config.close_timeout_ms.unwrap_or(5_000.0))?,
            max_instruction_bytes: config.max_instruction_bytes.unwrap_or(32_768),
        })
    }
}

fn prepare_http(
    url: Option<&str>,
    configured_headers: BTreeMap<String, String>,
) -> io::Result<PreparedTransport> {
    let endpoint = reqwest::Url::parse(url.ok_or_else(|| invalid("missing MCP endpoint"))?)
        .map_err(|_| invalid("invalid MCP endpoint"))?;
    if !matches!(endpoint.scheme(), "http" | "https")
        || endpoint.host().is_none()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(invalid(
            "MCP endpoint requires HTTP(S) without URL credentials or fragments",
        ));
    }
    let mut headers = HashMap::new();
    for (name, value) in configured_headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid("invalid MCP header name"))?;
        if matches!(
            name.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "accept"
                | "content-type"
                | "mcp-session-id"
                | "mcp-protocol-version"
                | "mcp-method"
                | "mcp-name"
        ) {
            return Err(invalid("MCP headers cannot override transport framing"));
        }
        let mut value =
            HeaderValue::from_str(&value).map_err(|_| invalid("invalid MCP header value"))?;
        value.set_sensitive(true);
        if headers.insert(name, value).is_some() {
            return Err(invalid("duplicate MCP header"));
        }
    }
    Ok(PreparedTransport::Http { endpoint, headers })
}

impl PreparedServer {
    async fn connect(
        &mut self,
        redirected: Arc<AtomicBool>,
        tasks: CatalogTasks,
        deadline: Instant,
        automatic: bool,
    ) -> io::Result<Option<Connection>> {
        let changed = Arc::new(AtomicBool::new(false));
        let resources = ResourceCache::default();
        let handler = Handler {
            changed: changed.clone(),
            protocol_version: match self.transport {
                PreparedTransport::Http { .. } => ProtocolVersion::LATEST,
                PreparedTransport::Stdio(_) => ProtocolVersion::V_2025_11_25,
            },
            resources: resources.clone(),
        };
        let connect_error = || {
            invalid(format!(
                "could not connect to MCP server {}",
                self.server_name
            ))
        };
        let (client, child) = match &mut self.transport {
            PreparedTransport::Http { endpoint, headers } => {
                let http = measure_mcp!(
                    HttpClient,
                    reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                            redirected.store(true, Ordering::Release);
                            attempt.stop()
                        }))
                        .retry(reqwest::retry::never())
                        .timeout(self.startup.max(self.call_timeout).max(self.close_timeout))
                        .build()
                )
                .map_err(|_| invalid("could not configure MCP HTTP client"))?;
                let transport = StreamableHttpClientTransport::with_client(
                    CatalogHttp::new(http, tasks.clone()),
                    StreamableHttpClientTransportConfig::with_uri(endpoint.as_str())
                        .custom_headers(std::mem::take(headers))
                        .max_concurrent_requests(1)
                        .control_request_timeout(self.close_timeout)
                        .reinit_on_expired_session(false),
                );
                let negotiate = handler.serve_with_lifecycle(
                    transport,
                    ClientLifecycleMode::Auto {
                        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                        legacy_version: Some(ProtocolVersion::V_2025_11_25),
                    },
                );
                let client = measure_mcp!(HttpNegotiation, timeout_at(deadline, negotiate).await)
                    .map_err(|_| startup_timeout())?
                    .map_err(|_| connect_error())?;
                (client, None)
            }
            PreparedTransport::Stdio(config) => {
                let Some((client, child)) = config
                    .connect(
                        handler,
                        tasks.clone(),
                        deadline,
                        self.close_timeout,
                        automatic,
                    )
                    .await
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::InvalidData {
                            connect_error()
                        } else {
                            error
                        }
                    })?
                else {
                    return Ok(None);
                };
                (client, Some(child))
            }
        };
        let dynamic_stdio = automatic
            && child.is_some()
            && client.peer_info().as_ref().is_some_and(|info| {
                info.capabilities
                    .tools
                    .as_ref()
                    .and_then(|tools| tools.list_changed)
                    == Some(true)
            });
        let connection = Connection {
            client,
            changed,
            call_timeout: self.call_timeout,
            close_timeout: self.close_timeout,
            child,
            catalog: tasks,
            resources,
        };
        if dynamic_stdio {
            close_connections(vec![connection]).await?;
            return Ok(None);
        }
        Ok(Some(connection))
    }
}

impl StdioConfig {
    async fn connect(
        &self,
        handler: Handler,
        tasks: CatalogTasks,
        deadline: Instant,
        close_timeout: Duration,
        automatic: bool,
    ) -> io::Result<Option<(Client, Child)>> {
        if automatic {
            let discovery = ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            };
            match self
                .connect_once(
                    handler.clone(),
                    tasks.clone(),
                    discovery,
                    deadline,
                    close_timeout,
                )
                .await?
            {
                Ok(connection) => return Ok(Some(connection)),
                Err(
                    ClientInitializeError::JsonRpcError(_)
                    | ClientInitializeError::ConnectionClosed(_)
                    | ClientInitializeError::ExpectedInitResponse(None)
                    | ClientInitializeError::ExpectedInitResult(_),
                ) => {
                    // Older stdio SDKs can exit or consume their startup state when probed.
                    // connect_once has already reaped that process.
                }
                Err(_) => return Ok(None),
            }
        }

        self.connect_once(
            handler,
            tasks,
            ClientLifecycleMode::Initialize,
            deadline,
            close_timeout,
        )
        .await?
        .map(Some)
        .map_err(|_| invalid("MCP stdio initialization failed"))
    }

    async fn connect_once(
        &self,
        handler: Handler,
        tasks: CatalogTasks,
        lifecycle: ClientLifecycleMode,
        deadline: Instant,
        close_timeout: Duration,
    ) -> io::Result<Result<(Client, Child), ClientInitializeError>> {
        if Instant::now() >= deadline {
            return Err(startup_timeout());
        }
        let (transport, mut child) = self.spawn(tasks)?;
        let result = timeout_at(deadline, handler.serve_with_lifecycle(transport, lifecycle)).await;
        match result {
            Ok(Ok(client)) => Ok(Ok((client, child))),
            failure => {
                reap_child(&mut child, Instant::now() + close_timeout, close_timeout).await?;
                match failure {
                    Ok(Err(error)) => Ok(Err(error)),
                    Err(_) => Err(startup_timeout()),
                    Ok(Ok(_)) => unreachable!(),
                }
            }
        }
    }
}

async fn reap_child(
    child: &mut Child,
    deadline: Instant,
    close_timeout: Duration,
) -> io::Result<bool> {
    if let Ok(result) = timeout_at(deadline, child.wait()).await {
        result?;
        return Ok(true);
    }
    child.start_kill()?;
    timeout(close_timeout, child.wait())
        .await
        .map_err(|_| io::Error::other("MCP stdio child did not exit after termination"))??;
    Ok(false)
}

async fn close_connections(connections: Vec<Connection>) -> io::Result<()> {
    let mut failure = false;
    for mut connection in connections {
        let deadline = Instant::now() + connection.close_timeout;
        failure |= !matches!(
            connection
                .client
                .close_with_timeout(connection.close_timeout)
                .await,
            Ok(Some(_))
        );
        if let Some(mut child) = connection.child {
            failure |= !matches!(
                reap_child(&mut child, deadline, connection.close_timeout).await,
                Ok(true)
            );
        }
    }
    if failure {
        return Err(io::Error::other("MCP connection cleanup was incomplete"));
    }
    Ok(())
}

async fn wait_for_cancel(cancellation: &Cancellation) {
    while !cancellation.is_cancelled() {
        sleep(Duration::from_millis(25)).await;
    }
}

fn public_name(server: &str, raw: &str) -> String {
    let joined = format!("mcp__{server}__{raw}");
    let normalized = joined
        .encode_utf16()
        .map(|unit| {
            u8::try_from(unit)
                .ok()
                .filter(|&byte| name_byte(byte))
                .map_or('_', char::from)
        })
        .collect::<String>();
    if joined == normalized && normalized.len() <= 64 {
        return normalized;
    }
    let hash = format!(
        "{:x}",
        Sha256::digest(format!("{server}\0{raw}").as_bytes())
    );
    format!(
        "{}_{}",
        &normalized[..normalized.len().min(51)],
        &hash[..12]
    )
}

fn name_byte(value: u8) -> bool {
    value.is_ascii_alphanumeric() || matches!(value, b'_' | b'-')
}

fn render_content(content: &Value, name: &str, failed: bool) -> String {
    let blocks = content.as_array().map_or(&[][..], Vec::as_slice);
    let invalid_images: HashMap<_, _> = blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| !failed && block["type"] == "image")
        .filter_map(|(index, block)| image_error(block).map(|reason| (index, reason)))
        .collect();
    let lines = blocks.iter().enumerate().filter_map(|(index, block)| {
        let media_type = || block["mimeType"].as_str().unwrap_or("unknown media type");
        match block["type"].as_str() {
            Some("text") => block["text"].as_str().map(str::to_owned),
            Some("resource_link") => Some(match (block["name"].as_str(), block["uri"].as_str()) {
                (Some(name), Some(uri)) => format!("Resource link: {name} ({uri})"),
                _ => "[resource link unavailable: the MCP block is missing its name or URI]".into(),
            }),
            Some("resource") => Some("[embedded resource unsupported; raw resource data remains available to programmatic callers]".into()),
            Some("audio") => Some(format!("[audio result unsupported: {}; raw audio data remains available to programmatic callers]", media_type())),
            Some("image") => {
                let reason = if failed {
                    "this result was not admitted to durable model context"
                } else if invalid_images.is_empty() {
                    "no attachment store is mounted"
                } else {
                    invalid_images.get(&index).copied().unwrap_or("another image in the same result was invalid")
                };
                Some(format!("[image unavailable: {}; {reason}; raw image data remains available to programmatic callers]", media_type()))
            }
            Some(kind) => Some(format!("[unsupported MCP content type: {kind}]")),
            None => Some("[unsupported MCP content block: expected an object]".into()),
        }
    }).collect::<Vec<_>>();
    if lines.is_empty() {
        format!("({name} returned no model-visible content)")
    } else {
        lines.join("\n")
    }
}

fn image_error(block: &Value) -> Option<&'static str> {
    if !matches!(
        block["mimeType"].as_str(),
        Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
    ) {
        return Some("the declared media type is not PNG, JPEG, WebP, or GIF");
    }
    block["data"]
        .as_str()
        .is_none_or(|data| STANDARD.decode(data).is_err())
        .then_some("the image data is not canonical base64")
}

fn execution_error(message: impl std::fmt::Display) -> ToolReply {
    ToolReply::failure(
        format!("Error: {message}"),
        "ToolExecutionError",
        "TOOL_EXECUTION_FAILED",
    )
}

fn arguments_error() -> ToolReply {
    ToolReply::failure(
        "Invalid MCP tool arguments".into(),
        "ToolArgsError",
        "TOOL_ARGS_INVALID",
    )
}

fn duration(value: f64) -> io::Result<Duration> {
    if value <= 0.0 || value > f64::from(i32::MAX) {
        return Err(invalid("invalid MCP timeout"));
    }
    Ok(Duration::from_millis(value.ceil() as u64))
}

fn startup_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "MCP startup timed out")
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
