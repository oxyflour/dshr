use std::collections::{HashMap, HashSet};
use std::future::ready;
use std::io;
use std::sync::{Arc, Mutex};

use futures_util::{StreamExt, stream::BoxStream};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue};
use rmcp::model::{ClientJsonRpcMessage, ClientRequest, RequestId, ServerJsonRpcMessage};
use rmcp::transport::streamable_http_client::{
    HttpStatusError, SseError, StreamableHttpClient, StreamableHttpError,
    StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use sse_stream::{Sse, SseStream};

type HttpError = StreamableHttpError<reqwest::Error>;
type HttpReply = Result<StreamableHttpPostResponse, HttpError>;
type Headers = HashMap<HeaderName, HeaderValue>;
type Events = BoxStream<'static, Result<Sse, SseError>>;
#[derive(Clone)]
pub(super) struct CatalogTasks {
    tools: Arc<Mutex<Option<HashSet<String>>>>,
    resource: Arc<Mutex<Option<ResourceExchange>>>,
}

#[derive(Default)]
struct ResourceExchange {
    id: Option<RequestId>,
    result: Option<Box<RawValue>>,
}

pub(super) struct ResourceCapture<'a>(&'a Mutex<Option<ResourceExchange>>);

impl ResourceCapture<'_> {
    pub(super) fn take(&self, id: &RequestId) -> Option<Box<RawValue>> {
        let exchange = self.0.lock().unwrap().take()?;
        (exchange.id.as_ref() == Some(id))
            .then_some(exchange.result)
            .flatten()
    }
}

impl Drop for ResourceCapture<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}

impl CatalogTasks {
    pub(super) fn new() -> Self {
        Self {
            tools: Arc::new(Mutex::new(Some(HashSet::new()))),
            resource: Arc::new(Mutex::new(None)),
        }
    }

    pub(super) fn finish(&self) -> HashSet<String> {
        self.tools.lock().unwrap().take().unwrap_or_default()
    }

    pub(super) fn capture_resource(&self) -> ResourceCapture<'_> {
        self.resource
            .lock()
            .unwrap()
            .replace(ResourceExchange::default());
        ResourceCapture(&self.resource)
    }

    pub(super) fn track_request(&self, message: &ClientJsonRpcMessage) -> bool {
        let ClientJsonRpcMessage::Request(request) = message else {
            return false;
        };
        if !is_resource_request(&request.request) {
            return false;
        }
        if let Some(exchange) = self.resource.lock().unwrap().as_mut()
            && exchange.id.as_ref() != Some(&request.id)
        {
            exchange.id = Some(request.id.clone());
            exchange.result = None;
        }
        true
    }

    fn observe_resource(&self, payload: &[u8]) {
        #[derive(Deserialize)]
        struct Response<'a> {
            id: RequestId,
            #[serde(borrow)]
            result: &'a RawValue,
        }

        let mut state = self.resource.lock().unwrap();
        if let Some(exchange) = state.as_mut()
            && exchange.result.is_none()
            && let Some(id) = exchange.id.as_ref()
            && let Ok(response) = serde_json::from_slice::<Response<'_>>(payload)
            && &response.id == id
        {
            exchange.result = Some(response.result.to_owned());
        }
    }

    pub(super) fn decode_stdio(&self, line: &str) -> serde_json::Result<ServerJsonRpcMessage> {
        self.decode(line.as_bytes())
    }

    fn decode(&self, payload: &[u8]) -> serde_json::Result<ServerJsonRpcMessage> {
        self.observe_resource(payload);
        if let Some(required) = self.tools.lock().unwrap().as_mut() {
            let value = serde_json::from_slice(payload)?;
            record_tasks(required, &value);
            serde_json::from_value(value)
        } else {
            serde_json::from_slice(payload)
        }
    }
}

pub(super) fn is_resource_request(request: &ClientRequest) -> bool {
    matches!(
        request,
        ClientRequest::ListResourcesRequest(_)
            | ClientRequest::ListResourceTemplatesRequest(_)
            | ClientRequest::ReadResourceRequest(_)
    )
}

// rmcp's typed Tool drops the legacy execution field. Inspect catalog replies
// at the wire boundary and delegate the rest of the transport to rmcp.
#[derive(Clone)]
pub(super) struct CatalogHttp {
    client: reqwest::Client,
    required: CatalogTasks,
}

impl CatalogHttp {
    pub(super) fn new(client: reqwest::Client, required: CatalogTasks) -> Self {
        Self { client, required }
    }

    async fn post_inspected(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> HttpReply {
        let mut request = self
            .client
            .post(uri.as_ref())
            .headers(headers.into_iter().collect())
            .header(ACCEPT, "text/event-stream, application/json");
        if let Some(session) = session.as_deref() {
            request = request.header("Mcp-Session-Id", session);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let mut response = request.json(&message).send().await?;
        let status = response.status();
        if matches!(status.as_u16(), 202 | 204) {
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        if status.as_u16() == 404 && session.is_some() {
            return Err(HttpError::SessionExpired);
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok());
        let mime = content_type
            .and_then(|value| value.split(';').next())
            .map(str::trim);
        let response_session = response
            .headers()
            .get("Mcp-Session-Id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if mime.is_some_and(|mime| mime.eq_ignore_ascii_case("application/json"))
            && !matches!(status.as_u16(), 401 | 403 | 429)
            && !status.is_redirection()
        {
            let mut buffer = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if chunk.len() > limits.max_json_response_size - buffer.len() {
                    return Err(HttpError::ResponseBodyTooLarge {
                        max_size: limits.max_json_response_size,
                    });
                }
                buffer.extend_from_slice(&chunk);
            }
            let message = self.required.decode(&buffer)?;
            if status.is_success() || matches!(message, ServerJsonRpcMessage::Error(_)) {
                return Ok(StreamableHttpPostResponse::Json(message, response_session));
            }
        } else if status.is_success()
            && mime.is_some_and(|mime| mime.eq_ignore_ascii_case("text/event-stream"))
        {
            // Discovery has a bounded total response size, including SSE framing.
            let stream =
                response
                    .bytes_stream()
                    .scan(limits.max_sse_event_size, |remaining, chunk| {
                        let item = match chunk {
                            Ok(chunk) if chunk.len() <= *remaining => {
                                *remaining -= chunk.len();
                                Ok(chunk)
                            }
                            Ok(_) => Err(io::Error::other(
                                "MCP catalog SSE response exceeded its size limit",
                            )),
                            Err(error) => Err(io::Error::other(error)),
                        };
                        ready(Some(item))
                    });
            let events = inspect(
                SseStream::from_bytes_stream(stream).boxed(),
                self.required.clone(),
            );
            return Ok(StreamableHttpPostResponse::Sse(events, response_session));
        } else if status.is_success() {
            return Err(HttpError::UnexpectedContentType(
                content_type.map(str::to_owned),
            ));
        }
        Err(HttpStatusError::new(status.as_u16(), None).into())
    }
}

impl StreamableHttpClient for CatalogHttp {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
    ) -> HttpReply {
        self.post_message_with_response_limits(
            uri,
            message,
            session,
            token,
            headers,
            Default::default(),
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> HttpReply {
        if self.required.track_request(&message)
            || matches!(&message, ClientJsonRpcMessage::Request(request)
            if matches!(request.request, ClientRequest::ListToolsRequest(_)))
        {
            return self
                .post_inspected(uri, message, session, token, headers, limits)
                .await;
        }
        self.client
            .post_message_with_response_limits(uri, message, session, token, headers, limits)
            .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<Events, HttpError> {
        self.get_stream_with_max_sse_event_size(
            uri,
            session,
            last,
            token,
            headers,
            StreamableHttpResponseLimits::default().max_sse_event_size,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: Headers,
        max_size: usize,
    ) -> Result<Events, HttpError> {
        let events = self
            .client
            .get_stream_with_max_sse_event_size(uri, session, last, token, headers, max_size)
            .await?;
        Ok(inspect(events, self.required.clone()))
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<(), HttpError> {
        self.client
            .delete_session(uri, session, token, headers)
            .await
    }
}

fn inspect(events: Events, required: CatalogTasks) -> Events {
    events
        .inspect(move |event| {
            let Ok(event) = event else {
                return;
            };
            let Some(payload) = &event.data else {
                return;
            };
            required.observe_resource(payload.as_bytes());
            if let Some(required) = required.tools.lock().unwrap().as_mut()
                && let Ok(value) = serde_json::from_str(payload)
            {
                record_tasks(required, &value);
            }
        })
        .boxed()
}

fn record_tasks(required: &mut HashSet<String>, value: &Value) {
    let Some(tools) = value["result"]["tools"].as_array() else {
        return;
    };
    required.extend(
        tools
            .iter()
            .filter(|tool| tool["execution"]["taskSupport"] == "required")
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned)),
    );
}
