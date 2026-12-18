use crate::child_turns::ActiveSession;
use crate::compatibility_host::{desktop_installation, reference_candidates};
use crate::input_catalog::Commands;
use dshr_agent_core::InteractiveSessions;
use dshr_plugin_host::{DesktopFileSearch, profile::ProfilePlan};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::{collections::HashMap, io, rc::Rc};
use tokio::{
    sync::OnceCell,
    task::{AbortHandle, JoinSet},
};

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

    async fn catalog(self, method: &str, session: &str) -> io::Result<Value> {
        let preset = self.preset.as_deref();
        let value = if method == "commands/list" {
            Commands::project(&self.home, preset, self.locked)
                .await?
                .list
        } else {
            json!({"skills":crate::input_catalog::skills(&self.home, preset, self.locked,
                &self.workspace,self.current.as_deref(),session).await?})
        };
        Ok(json!({"ok":true,"value":value}))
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
            dshr_agent_core::plugin_runtime(),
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

fn allowed(method: &str, args: &Value, session: &str) -> bool {
    !session.is_empty()
        && match method {
            "skills/list" => args["request"]["sessionId"] == session,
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
        message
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
            Some("track")
                if message["serial"] == self.serial
                    && (message["frozen"] == true
                        || !message["draft"].as_str().is_some_and(|s| s.contains('@'))) =>
            {
                self.release_files();
            }
            _ => {}
        }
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
        let references = self.references.clone();
        let files = self.files.clone();
        let serial = self.serial;
        let handle = self.jobs.spawn_local(async move {
            let result = match references.filter(|_| permitted) {
                Some(scope) if matches!(method.as_str(), "skills/list" | "commands/list") => {
                    scope.catalog(&method, &session).await
                }
                Some(scope) => scope.candidates(&method, session, args, files).await,
                None => Err(io::ErrorKind::PermissionDenied.into()),
            }
            .unwrap_or_else(|error| {
                json!({"ok":false,"error":{"code":"gateway/service-unavailable",
                "message":error.to_string()}})
            });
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
    #[ignore = "requires the locked Windows desktop"]
    fn installed_custom_catalog_is_scoped_to_the_current_request() -> io::Result<()> {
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
                    assert_eq!(reply["kind"], "reply");
                    assert_eq!(
                        reply["result"]["value"],
                        crate::input_catalog::Commands::project(
                            root.path(),
                            Some("standard"),
                            false
                        )
                        .await?
                        .list
                    );
                }
            }
            Ok(())
        })
    }

    #[test]
    fn expired_catalog_request_cannot_reach_a_new_session() -> io::Result<()> {
        let mut services = Services::default();
        services.prepare(&mut json!({"kind":"show", "serial":2, "session":"new"}));
        assert!(
            services
                .dispatch(json!({"kind":"service", "serial":1, "id":7,
            "method":"commands/list", "args":{"agentId":"old"}}))?
                .is_none()
        );
        assert!(services.active.is_empty());
        assert!(services.jobs.is_empty());
        Ok(())
    }

    #[test]
    fn embedded_ui_limits_service_scope() {
        assert!(allowed("commands/list", &json!({"agentId":"a"}), "a"));
        assert!(!allowed("commands/list", &json!({"agentId":"stale"}), "a"));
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
        assert!(message.get("connected").is_none());
        assert!(!allowed(
            "sessionReferenceResolver/candidates",
            &json!({"agentId":"b"}),
            "a"
        ));
        let mut late = json!({"kind":"connection","serial":0,"url":"http://127.0.0.1:1234/"});
        services.prepare(&mut late);
        assert!(late.get("url").is_none());
        assert_eq!(services.serial, 1);
    }
}
