use crate::compatibility_host::{ActiveSession, desktop_installation, reference_candidates};
use dshr_agent_core::InteractiveSessions;
use dshr_plugin_host::{DesktopFileSearch, profile::ProfilePlan};
use reqwest::{Client, header};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::{collections::HashMap, io, rc::Rc};
use tokio::{
    sync::OnceCell,
    task::{AbortHandle, JoinSet},
};
use url::Url;

use crate::{conversation::session_export::authenticated_host, web_compat::host_url};

#[derive(serde::Deserialize, Clone)]
struct ReferenceScope {
    home: PathBuf,
    workspace: PathBuf,
    current: Option<PathBuf>,
    preset: Option<String>,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    files: bool,
    #[serde(default)]
    sessions: bool,
}

impl ReferenceScope {
    fn config(&self, id: &str) -> io::Result<Value> {
        let name = format!("@deepseek-ai/dsh-{id}");
        let plan = ProfilePlan::desktop_builtins(
            &self.home.join("official-desktop"),
            vec![json!({"id":id,"name":name})],
        )?;
        plan.enabled_config(id, &name).cloned()
    }

    fn sessions(&self, id: String, query: String) -> io::Result<Value> {
        let config = self.config("session-reference")?;
        let limit = match config.get("candidateLimit") {
            None => 50,
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| io::Error::other("会话引用数量无效。"))?,
        };
        let store = InteractiveSessions::open(&self.home.join("sessions"))?;
        let entries = store.reference_catalog(&HashMap::new())?;
        let active = ActiveSession {
            store,
            workspace: self.workspace.clone(),
            id,
        };
        Ok(reference_candidates(
            &active,
            &entries,
            &query,
            limit.min(entries.len()),
        ))
    }

    async fn catalog(self, method: &str, session: &str) -> io::Result<Option<Value>> {
        let preset = self.preset.as_deref();
        if !crate::stock_turn::eligible(&self.home, preset) {
            return Ok(None);
        }
        let value = if method == "commands/list" {
            crate::stock_turn::commands(preset, self.locked)?
        } else {
            let skills = crate::stock_turn::input_skills(&self.home, preset, self.locked)?;
            let root = self.workspace.canonicalize()?;
            let cwd = self
                .current
                .as_deref()
                .filter(|path| {
                    path.is_absolute()
                        && path.is_dir()
                        && path.canonicalize().is_ok_and(|dir| dir.starts_with(&root))
                })
                .unwrap_or(&self.workspace);
            json!({"skills":skills.list_for_input(session, cwd).await?})
        };
        Ok(Some(json!({"ok":true,"value":value})))
    }

    async fn open_files(&self) -> io::Result<DesktopFileSearch> {
        let scope = self.clone();
        let (directory, config, executable) = tokio::task::spawn_blocking(move || {
            let root = scope.workspace.canonicalize()?;
            let directory = scope
                .current
                .as_ref()
                .filter(|p| p.is_absolute())
                .and_then(|p| p.canonicalize().ok())
                .filter(|p| p.starts_with(&root) && p.is_dir())
                .unwrap_or(root);
            Ok::<_, io::Error>((
                directory,
                scope.config("file-reference-local")?,
                desktop_installation()?,
            ))
        })
        .await??;
        DesktopFileSearch::open(
            &executable,
            &self.home.join("official-desktop"),
            &directory,
            config,
        )
        .await
    }

    async fn candidates(
        self,
        method: &str,
        id: String,
        args: Value,
        files: Rc<OnceCell<DesktopFileSearch>>,
    ) -> io::Result<Value> {
        let query = args["query"]
            .as_str()
            .ok_or_else(|| io::Error::other("无效引用。"))?
            .to_owned();
        let value = match method {
            "sessionReferenceResolver/candidates" if self.sessions => {
                tokio::task::spawn_blocking(move || self.sessions(id, query)).await??
            }
            "fileReferences/list" if self.files => {
                files
                    .get_or_try_init(|| self.open_files())
                    .await?
                    .list(&query)
                    .await?
            }
            _ => return Err(io::ErrorKind::PermissionDenied.into()),
        };
        Ok(json!({"ok":true,"value":value}))
    }
}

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
            "commands/execute" => {
                args["agentId"] == session
                    && args["line"]
                        .as_str()
                        .and_then(|line| line.split_whitespace().next())
                        .is_some_and(|name| {
                            matches!(name, "/goal" | "/plan" | "/compact" | "/feedback")
                        })
            }
            "commands/list" | "fileReferences/list" | "sessionReferenceResolver/candidates" => {
                args["agentId"] == session
            }
            _ => false,
        }
}

#[derive(Default)]
pub(super) struct Services {
    serial: u64,
    session: String,
    connection: Option<Rc<Connection>>,
    references: Option<ReferenceScope>,
    menu_open: bool,
    files: Rc<OnceCell<DesktopFileSearch>>,
    jobs: JoinSet<Value>,
    active: HashMap<u64, AbortHandle>,
}

impl Services {
    pub(super) fn prepare(&mut self, message: &mut Value) {
        let scope = message
            .as_object_mut()
            .and_then(|row| row.remove("referenceScope"));
        let url = message
            .as_object_mut()
            .and_then(|object| object.remove("url"));
        match message["kind"].as_str() {
            Some("show" | "hide") => {
                self.release_files();
                *self = Self::default();
                if let Some(mut scope) =
                    scope.and_then(|v| serde_json::from_value::<ReferenceScope>(v).ok())
                {
                    scope.files = message["files"] == true;
                    scope.sessions = message["sessions"] == true;
                    self.references = Some(scope);
                }
                self.serial = message["serial"].as_u64().unwrap_or_default();
                self.session = message["session"].as_str().unwrap_or_default().to_owned();
            }
            Some("track") if message["serial"] == self.serial => {
                if message["frozen"] == true
                    || !message["draft"].as_str().is_some_and(|s| s.contains('@'))
                {
                    self.release_files();
                }
                return;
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

    fn release_files(&mut self) {
        let files = std::mem::take(&mut self.files);
        if files.initialized() {
            tokio::task::spawn_local(async move {
                if let Some(search) = files.get() {
                    search.close().await;
                }
            });
        }
    }

    pub(super) fn dispatch(&mut self, mut frame: Value) -> io::Result<Option<Value>> {
        if frame["kind"] == "frame" && frame["serial"] == self.serial {
            let open = frame["open"] == true;
            if self.menu_open && !open {
                self.release_files();
            }
            self.menu_open = open;
        }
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
        let permitted = allowed(&method, &args, &self.session);
        let session = self.session.clone();
        let connection = self.connection.clone();
        let references = self.references.clone();
        let files = self.files.clone();
        let serial = self.serial;
        let handle = self.jobs.spawn_local(async move {
            let result = if !permitted {
                None
            } else if connection.is_none() && matches!(method.as_str(), "skills/list" | "commands/list") {
                match references {
                    Some(scope) => match scope.catalog(&method, &session).await {
                        Ok(Some(result)) => Some(result),
                        Ok(None) => return json!({"kind":"catalogFallback","id":id,"serial":serial}),
                        Err(error) => Some(json!({"ok":false,"error":{"code":"gateway/service-unavailable","message":error.to_string()}})),
                    },
                    None => return json!({"kind":"catalogFallback","id":id,"serial":serial}),
                }
            } else if matches!(method.as_str(),"fileReferences/list"|"sessionReferenceResolver/candidates") {
                match references {
                    Some(scope) => scope.candidates(&method,session,args,files).await.ok(),
                    None => None,
                }
            } else {
                match connection {
                    Some(conn) => conn.call(&method,args).await.ok(),
                    None => None,
                }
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
    fn session_candidates_do_not_open_a_session_or_consult_a_host() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let workspace = temp.path().join("workspace");
        let other = temp.path().join("remote");
        std::fs::create_dir(&workspace)?;
        std::fs::create_dir(&other)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.save_draft(&other, "remote-source")?;
        let mut message = json!({"kind":"show","serial":1,"session":"blank","sessions":true,
            "referenceScope":{"home":home,"workspace":workspace}});
        let mut services = Services::default();
        services.prepare(&mut message);
        assert!(message.get("referenceScope").is_none());
        let scope = services.references.unwrap();
        let candidates = scope.sessions("blank".into(), "remote-source".into())?;
        assert_eq!(candidates[0]["sessionId"], "remote-source");
        assert_eq!(candidates[0]["sameWorkspace"], false);
        assert!(
            candidates[0]["mention"]
                .as_str()
                .unwrap()
                .starts_with("@[remote-source](dsh-session:")
        );
        assert!(store.committed_log(&workspace, "blank").is_err());
        Ok(())
    }

    #[test]
    fn custom_catalog_fallback_is_scoped_to_the_current_request() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("official-desktop/profiles/desktop");
        std::fs::create_dir_all(&profile)?;
        std::fs::write(
            profile.join("cordis.patch.yml"),
            "- id: tool-skill\n  disabled: true\n",
        )?;
        let mut services = Services::default();
        services.prepare(&mut json!({"kind":"show","serial":1,"session":"active",
            "referenceScope":{"home":root.path(),"workspace":root.path()}}));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        tokio::task::LocalSet::new().block_on(&runtime, async {
            for (id, agent) in [(1, "stale"), (2, "active")] {
                services.dispatch(json!({"kind":"service","serial":1,"id":id,
                    "method":"commands/list","args":{"agentId":agent}}))?;
                let reply = services.reply().await;
                assert_eq!(reply["id"], id);
                if id == 1 {
                    assert_eq!(reply["result"]["ok"], false);
                } else {
                    assert_eq!(reply["kind"], "catalogFallback");
                }
            }
            Ok(())
        })
    }

    #[test]
    fn embedded_ui_limits_service_scope() {
        assert!(allowed("commands/list", &json!({"agentId":"a"}), "a"));
        for method in [
            "session/modelCatalog",
            "session/selectModel",
            "agentPresets/select",
            "agentTeams/setEnabled",
            "commands/execute",
        ] {
            assert!(!allowed(
                method,
                &json!({"agentId":"a","request":{"sessionId":"a"},"line":"/permission workspace-write"}),
                "a"
            ));
        }
        assert!(!allowed(
            "commands/execute",
            &json!({"agentId":"b","line":"/plan"}),
            "a"
        ));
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
        assert!(!allowed(
            "sessionReferenceResolver/candidates",
            &json!({"agentId":"b"}),
            "a"
        ));
        let mut late = json!({"kind":"connection","serial":0,"url":"http://127.0.0.1:1234/"});
        services.prepare(&mut late);
        assert!(late.get("url").is_none());
        assert!(services.connection.is_none());
    }
}
