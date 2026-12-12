use reqwest::{Client, header};
use serde_json::{Value, json};
use std::{collections::HashMap, io, rc::Rc};
use tokio::{
    sync::OnceCell,
    task::{AbortHandle, JoinSet},
};
use url::Url;

use crate::{conversation::session_export::authenticated_host, web_compat::host_url};

// Transitional adapter for services still owned by the compatibility Host.
// The embedded JS context never sees the bootstrap URL or session cookie.
struct Connection {
    url: Url,
    authentication: OnceCell<(Client, header::HeaderValue)>,
}

impl Connection {
    async fn call(&self, method: &str, args: Value) -> io::Result<Value> {
        let (client, cookie) = self
            .authentication
            .get_or_try_init(|| authenticated_host(&self.url))
            .await?;
        let body =
            json!({"type":"client-request","method":method,"rpcId":method,"payload":{"args":args}});
        let data = client
            .post(
                self.url
                    .join(&format!("/api/{method}"))
                    .map_err(io::Error::other)?,
            )
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, self.url.origin().ascii_serialization())
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(io::Error::other)?
            .error_for_status()
            .map_err(io::Error::other)?
            .bytes()
            .await
            .map_err(io::Error::other)?;
        let mut reply: Value = serde_json::from_slice(&data)?;
        if !reply["result"]["ok"].is_boolean() {
            return Err(io::Error::other("invalid service response"));
        }
        Ok(reply["result"].take())
    }
}

fn allowed(method: &str, args: &Value, session: &str) -> bool {
    !session.is_empty()
        && match method {
            "skills/list" => args["request"]["sessionId"] == session,
            "commands/execute" => args["agentId"] == session && args["line"].as_str()
                .and_then(|line| line.split_whitespace().next())
                .is_some_and(|name|matches!(name,"/goal"|"/plan"|"/compact"|"/feedback")),
            "commands/list"
            | "fileReferences/list"
            | "sessionReferenceResolver/candidates" => args["agentId"] == session,
            _ => false,
        }
}

#[derive(Default)]
pub(super) struct Services {
    serial: u64,
    session: String,
    connection: Option<Rc<Connection>>,
    jobs: JoinSet<Value>,
    active: HashMap<u64, AbortHandle>,
}

impl Services {
    pub(super) fn prepare(&mut self, message: &mut Value) {
        let url = message
            .as_object_mut()
            .and_then(|object| object.remove("url"));
        match message["kind"].as_str() {
            Some("show" | "hide") => {
                *self = Self::default();
                self.serial = message["serial"].as_u64().unwrap_or_default();
                self.session = message["session"].as_str().unwrap_or_default().to_owned();
            }
            Some("connection") if message["serial"] == self.serial => {}
            _ => return,
        }
        self.connection = url
            .as_ref()
            .and_then(Value::as_str)
            .and_then(host_url)
            .map(|url| {
                Rc::new(Connection {
                    url,
                    authentication: OnceCell::new(),
                })
            });
        message["connected"] = json!(self.connection.is_some());
    }

    pub(super) fn dispatch(&mut self, mut frame: Value) -> io::Result<Option<Value>> {
        if !matches!(frame["kind"].as_str(), Some("service" | "cancelService")) {
            return Ok(Some(frame));
        }
        if frame["serial"] != self.serial {
            return Ok(None);
        }
        let id = frame["id"]
            .as_u64()
            .ok_or_else(|| io::Error::other("missing request id"))?;
        if frame["kind"] == "cancelService" {
            if let Some(job) = self.active.remove(&id) {
                job.abort();
            }
            return Ok(None);
        }
        let method = frame["method"].as_str().unwrap_or_default().to_owned();
        let args = frame["args"].take();
        let connection = self
            .connection
            .clone()
            .filter(|_| allowed(&method, &args, &self.session));
        let serial = self.serial;
        let handle = self.jobs.spawn_local(async move {
            let result = match connection {
                Some(conn) => conn.call(&method, args).await.ok(),
                None => None,
            }.unwrap_or_else(|| json!({"ok":false,"error":{"code":"gateway/service-unavailable","message":"当前会话服务不可用。"}}));
            json!({"kind":"reply","id":id,"serial":serial,"result":result})
        });
        self.active.insert(id, handle);
        Ok(None)
    }

    pub(super) async fn reply(&mut self) -> Value {
        while let Some(result) = self.jobs.join_next().await {
            if let Ok(frame) = result
                && self.active.remove(&frame["id"].as_u64().unwrap()).is_some()
            {
                return frame;
            }
        }
        std::future::pending().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ui_limits_service_scope() {
        assert!(allowed("commands/list", &json!({"agentId":"a"}), "a"));
        for method in ["session/modelCatalog","session/selectModel","agentPresets/select","agentTeams/setEnabled","commands/execute"] {
            assert!(!allowed(method, &json!({"agentId":"a","request":{"sessionId":"a"},"line":"/permission workspace-write"}), "a"));
        }
        assert!(!allowed("commands/execute", &json!({"agentId":"b","line":"/plan"}), "a"));
        assert!(!allowed(
            "session/selectModel",
            &json!({"request":{"sessionId":"b"}}),
            "a"
        ));
        assert!(!allowed("pluginManager/listPlugins", &json!({}), "a"));
        let mut services = Services::default();
        let mut message =
            json!({"kind":"show","serial":1,"session":"a","url":"https://example.com"});
        services.prepare(&mut message);
        assert!(message.get("url").is_none());
        assert_eq!(message["connected"], false);
        let mut late = json!({"kind":"connection","serial":0,"url":"http://127.0.0.1:1234/"});
        services.prepare(&mut late);
        assert!(late.get("url").is_none());
        assert!(services.connection.is_none());
    }
}
