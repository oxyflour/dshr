use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dshr_agent_core::{Cancellation, ToolDefinition, ToolReply};
use rmcp::model::{
    ClientRequest, ListResourceTemplatesRequest, ListResourcesRequest, PaginatedRequestParams,
    ReadResourceRequest, ReadResourceRequestParams, ServerResult,
};
use serde_json::{Value, json};
use tokio::time::Instant;

#[path = "mcp_resource_wire.rs"]
mod wire;
use wire::ResourceResult;

use super::{Connection, arguments_error, execution_error};

const MAX_PAGES: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum ResourceOperation {
    List,
    Templates,
    Read,
}

impl ResourceOperation {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "list_mcp_resources" => Some(Self::List),
            "list_mcp_resource_templates" => Some(Self::Templates),
            "read_mcp_resource" => Some(Self::Read),
            _ => None,
        }
    }

    pub(super) fn definition(self, name: &str) -> ToolDefinition {
        let description = match self {
            Self::List => "List resources available from an MCP server.",
            Self::Templates => "List parameterized resource URI templates from an MCP server.",
            Self::Read => {
                "Read an MCP resource by URI from the named server. Use a listed URI or an expanded resource template."
            }
        };
        let mut properties =
            json!({"server":{"type":"string","description":"Configured MCP server name."}});
        let required = if matches!(self, Self::Read) {
            properties["uri"] = json!({"type":"string","description":"Resource URI to read."});
            json!(["server", "uri"])
        } else {
            properties["cursor"] = json!({"type":"string","description":"Continuation cursor returned by this server."});
            json!(["server"])
        };
        ToolDefinition {
            name: name.to_owned().into(),
            description: description.into(),
            input_schema: json!({"type":"object","properties":properties,"required":required}),
        }
    }

    #[allow(clippy::result_large_err)]
    pub(super) fn arguments(self, text: &str) -> Result<(String, ResourceRequest), ToolReply> {
        let arguments: Value = serde_json::from_str(text).map_err(|_| arguments_error())?;
        let arguments = arguments.as_object().ok_or_else(arguments_error)?;
        let read = matches!(self, Self::Read);
        let argument = if read { "uri" } else { "cursor" };
        let server = arguments
            .get("server")
            .and_then(Value::as_str)
            .ok_or_else(arguments_error)?;
        let value = arguments
            .get(argument)
            .map(|value| value.as_str().ok_or_else(arguments_error))
            .transpose()?;
        let request = if read {
            ResourceRequest::Read(value.ok_or_else(arguments_error)?.to_owned())
        } else {
            ResourceRequest::List {
                templates: matches!(self, Self::Templates),
                cursor: value.map(str::to_owned),
            }
        };
        Ok((server.into(), request))
    }
}

pub(super) fn instructions<'a>(servers: impl Iterator<Item = &'a String>) -> String {
    let names = servers.collect::<Vec<_>>();
    format!(
        "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: {}.",
        json!(names)
    )
}

pub(super) enum ResourceRequest {
    List {
        templates: bool,
        cursor: Option<String>,
    },
    Read(String),
}

impl ResourceRequest {
    pub(super) async fn execute(
        self,
        server: &str,
        connection: &Connection,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        if connection.client.is_closed() {
            return Ok(execution_error("MCP resource server is disconnected"));
        }
        let cache_key = match &self {
            Self::Read(uri) => Some(CacheKey::Read(uri.clone())),
            Self::List {
                templates,
                cursor: None,
            } => Some(CacheKey::List(*templates)),
            Self::List { .. } => None,
        };
        if let Some(key) = &cache_key
            && let Some(text) = connection.resources.lookup_or_begin(key)
        {
            cancellation.check()?;
            return Ok(ToolReply::text(text, None));
        }
        let result = match self {
            Self::Read(uri) => {
                let request = ReadResourceRequest::new(ReadResourceRequestParams::new(uri));
                fetch_result(
                    connection,
                    cancellation,
                    request.into(),
                    "MCP resource read",
                    |result| matches!(result, ServerResult::ReadResourceResult(_)),
                )
                .await?
            }
            Self::List { templates, cursor } => {
                let available = connection
                    .client
                    .peer_info()
                    .as_ref()
                    .is_some_and(|info| info.capabilities.resources.is_some());
                if !available {
                    let empty = if templates {
                        r#"{"resourceTemplates":[]}"#
                    } else {
                        r#"{"resources":[]}"#
                    };
                    return Ok(ToolReply::text(
                        format!("MCP server: {server}\n{empty}"),
                        None,
                    ));
                }
                list(connection, cancellation, templates, cursor).await?
            }
        };
        let result = match result {
            Ok(result) => result,
            Err(reply) => return Ok(reply),
        };
        cancellation.check()?;
        let ttl_ms = result.ttl_ms();
        let text = format!("MCP server: {server}\n{}", result.render()?);
        if let Some(key) = cache_key {
            connection.resources.finish(key, ttl_ms, &text);
        }
        Ok(ToolReply::text(text, None))
    }
}

async fn list(
    connection: &Connection,
    cancellation: &Cancellation,
    templates: bool,
    cursor: Option<String>,
) -> io::Result<Result<ResourceResult, ToolReply>> {
    let aggregate = cursor.is_none();
    let mut current = match fetch_page(connection, cancellation, templates, cursor).await? {
        Ok(page) => page,
        Err(reply) => return Ok(Err(reply)),
    };
    if !aggregate {
        return Ok(Ok(current));
    }
    let items = if templates {
        "resourceTemplates"
    } else {
        "resources"
    };
    let mut first: Option<ResourceResult> = None;
    let mut pages = 1;
    while let Some(cursor) = current.cursor() {
        if pages == MAX_PAGES {
            return Ok(Err(execution_error(format!(
                "{}: exceeded listMaxPages ({MAX_PAGES}); server pagination did not terminate",
                method(templates)
            ))));
        }
        let next =
            match fetch_page(connection, cancellation, templates, Some(cursor.to_owned())).await? {
                Ok(page) => page,
                Err(reply) => return Ok(Err(reply)),
            };
        if next.cursor() == Some(cursor) && current.same_items(&next, items)? {
            break;
        }
        if let Some(first) = &mut first {
            first.append_items(&mut current, items);
        } else {
            first = Some(current);
        }
        current = next;
        pages += 1;
    }
    let mut all = match first {
        Some(mut first) => {
            first.append_items(&mut current, items);
            first
        }
        None => current,
    };
    all.clear_cursor();
    Ok(Ok(all))
}

fn method(templates: bool) -> &'static str {
    if templates {
        "resources/templates/list"
    } else {
        "resources/list"
    }
}

async fn fetch_page(
    connection: &Connection,
    cancellation: &Cancellation,
    templates: bool,
    cursor: Option<String>,
) -> io::Result<Result<ResourceResult, ToolReply>> {
    let params = cursor.map(|value| PaginatedRequestParams::default().with_cursor(Some(value)));
    let request: ClientRequest = if templates {
        params
            .map(ListResourceTemplatesRequest::with_param)
            .unwrap_or_default()
            .into()
    } else {
        params
            .map(ListResourcesRequest::with_param)
            .unwrap_or_default()
            .into()
    };
    fetch_result(
        connection,
        cancellation,
        request,
        method(templates),
        |result| match result {
            ServerResult::ListResourcesResult(_) => !templates,
            ServerResult::ListResourceTemplatesResult(_) => templates,
            _ => false,
        },
    )
    .await
}

async fn fetch_result(
    connection: &Connection,
    cancellation: &Cancellation,
    request: ClientRequest,
    operation: &str,
    valid: impl FnOnce(&ServerResult) -> bool,
) -> io::Result<Result<ResourceResult, ToolReply>> {
    Ok(
        match connection.request(request, cancellation, operation).await? {
            Ok((result, Some(raw))) if valid(&result) => ResourceResult::decode(&raw)
                .map_err(|_| execution_error(format!("{operation} returned an invalid result"))),
            Ok(_) => Err(execution_error(format!("{operation} failed"))),
            Err(reply) => Err(reply),
        },
    )
}

#[derive(Clone, Default)]
pub(super) struct ResourceCache(Arc<Mutex<CacheState>>);

#[derive(Default)]
struct CacheState {
    entries: VecDeque<CachedResource>,
    // NativeMcp holds its connection lock through a resource operation. A
    // matching notification can clear this slot while its fetch is in flight.
    loading: Option<CacheKey>,
}

#[derive(Clone, PartialEq, Eq)]
enum CacheKey {
    List(bool),
    Read(String),
}

struct CachedResource {
    key: CacheKey,
    expires_at: Instant,
    text: String,
}

impl ResourceCache {
    fn lookup_or_begin(&self, key: &CacheKey) -> Option<String> {
        let mut state = self.0.lock().unwrap();
        let now = Instant::now();
        state.entries.retain(|entry| entry.expires_at > now);
        if let Some(entry) = state.entries.iter().find(|entry| &entry.key == key) {
            Some(entry.text.clone())
        } else {
            state.loading = Some(key.clone());
            None
        }
    }

    fn finish(&self, key: CacheKey, ttl_ms: f64, text: &str) {
        let mut state = self.0.lock().unwrap();
        if state.loading.take().as_ref() != Some(&key) || ttl_ms <= 0.0 {
            return;
        }
        if matches!(key, CacheKey::Read(_))
            && state
                .entries
                .iter()
                .filter(|entry| matches!(entry.key, CacheKey::Read(_)))
                .count()
                >= 512
            && let Some(index) = state
                .entries
                .iter()
                .position(|entry| matches!(entry.key, CacheKey::Read(_)))
        {
            state.entries.remove(index);
        }
        state.entries.push_back(CachedResource {
            key,
            expires_at: Instant::now() + Duration::from_secs_f64(ttl_ms / 1000.0),
            text: text.into(),
        });
    }

    pub(super) fn invalidate_lists(&self) {
        self.invalidate(|key| matches!(key, CacheKey::List(_)));
    }

    pub(super) fn invalidate_read(&self, uri: &str) {
        self.invalidate(|key| matches!(key, CacheKey::Read(value) if value == uri));
    }

    fn invalidate(&self, matches: impl Fn(&CacheKey) -> bool) {
        let mut state = self.0.lock().unwrap();
        state.entries.retain(|entry| !matches(&entry.key));
        if state.loading.as_ref().is_some_and(matches) {
            state.loading = None;
        }
    }
}
