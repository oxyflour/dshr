use crate::executor::{desktop_installation, desktop_node_command};
use crate::shared_transport::SharedTransport;
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Weak},
    time::Duration,
};
use tokio::{
    runtime::Runtime,
    sync::{Mutex, oneshot},
};

const SOURCE: &str = concat!(
    include_str!("profile-runtime.mjs"),
    "\n",
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("model-stream.mjs"),
    "\n",
    include_str!("model-session.mjs"),
    "\n",
    include_str!("desktop-plugin.mjs"),
    "\n",
    include_str!("shared-transport.mjs"),
    "\n",
    include_str!("desktop-reference.mjs"),
    "\n",
    include_str!("desktop-applications.mjs"),
    "\n",
    include_str!("desktop-export.mjs"),
    "\n",
    include_str!("desktop-mcp-dispatch.mjs"),
    "\n",
    include_str!("desktop-delivery.mjs"),
    "\n",
    include_str!("desktop-schedule.mjs"),
    "\n",
    include_str!("desktop-settings.mjs"),
    "\n",
    include_str!("desktop-callback.mjs"),
    "\n",
    include_str!("desktop-remote.mjs"),
    "\n",
    include_str!("desktop-profile.mjs"),
    "\n",
    include_str!("desktop-metadata.mjs"),
    "\n",
    include_str!("desktop-turn.mjs"),
    "\n",
    include_str!("fetch-audit.mjs"),
    "\n",
    include_str!("session-routes.mjs"),
    "\n",
    include_str!("scoped-tools.mjs"),
    "\n",
    include_str!("desktop-shared.mjs")
);

// Callers include short-lived current-thread runtimes. Neither the IPC pump nor
// child reaping may depend on the lifetime of whichever caller arrived first.
static IO: LazyLock<io::Result<Runtime>> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("desktop-cordis")
        .enable_all()
        .build()
});
/// Injected by the Core service registry. Clones refer to the same child.
#[derive(Clone)]
pub struct PluginRuntime {
    slot: Arc<Mutex<Option<Slot>>>,
    pub(crate) graph: Arc<crate::desktop_graph::Graph>,
}

struct Slot {
    current: Weak<DesktopShared>,
    stopped: oneshot::Receiver<()>,
}

struct TempShim(PathBuf);

impl Drop for TempShim {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct DesktopShared {
    pub(crate) graph: Arc<crate::desktop_graph::Graph>,
    pub(crate) projection: Mutex<()>,
    leases: std::sync::Mutex<crate::desktop_leases::Leases>,
    executable: PathBuf,
    profile: PathBuf,
    node_shim: std::sync::OnceLock<TempShim>,
    pub(crate) transport: Arc<SharedTransport>,
    // Fields drop in order. Release the last client transport before waking the reaper.
    _release: oneshot::Sender<()>,
}

impl PluginRuntime {
    /// Drive asynchronous service calls on the existing transport runtime.
    pub fn dispatch_service<T: Send + 'static>(
        &self,
        task: impl Future<Output = T> + Send + 'static,
    ) -> io::Result<tokio::task::JoinHandle<T>> {
        Ok(IO
            .as_ref()
            .map_err(|e| io::Error::other(e.to_string()))?
            .spawn(task))
    }

    pub fn new(native: &[&'static str]) -> io::Result<Self> {
        Ok(Self {
            slot: Arc::new(Mutex::new(None)),
            graph: Arc::new(crate::desktop_graph::Graph::bundled(native)?),
        })
    }

    pub(crate) async fn acquire(
        &self,
        executable: &Path,
        profile: &Path,
    ) -> io::Result<Arc<DesktopShared>> {
        let mut slot = self.slot.lock().await;
        if let Some(previous) = slot.as_mut() {
            if let Some(host) = previous.current.upgrade()
                && host.transport.is_alive()
            {
                if host.executable != executable || host.profile != profile {
                    return Err(io::Error::other(
                        "desktop Cordis profile changed while in use",
                    ));
                }
                return Ok(host);
            }
            let _ = (&mut previous.stopped).await;
            *slot = None;
        }
        let runtime = IO.as_ref().map_err(|e| io::Error::other(e.to_string()))?;
        let transport = {
            let _entered = runtime.enter();
            Arc::new(SharedTransport::spawn(
                desktop_node_command(executable, SOURCE),
                &desktop_installation(executable)?,
                Some(profile),
            )?)
        };
        let (release, released) = oneshot::channel();
        let (done, stopped) = oneshot::channel();
        let host = Arc::new(DesktopShared {
            graph: self.graph.clone(),
            projection: Mutex::new(()),
            leases: Default::default(),
            executable: executable.to_owned(),
            profile: profile.to_owned(),
            node_shim: std::sync::OnceLock::new(),
            transport: transport.clone(),
            _release: release,
        });
        runtime.spawn(async move {
            // A window may hold a dead generation indefinitely. Reap the
            // failed worker before admitting a fresh lease. Never replay
            // calls or redirect callbacks from the old generation.
            tokio::select! {
                _ = released => {},
                _ = transport.failed() => {},
            }
            transport.close().await;
            let _ = done.send(());
        });
        *slot = Some(Slot {
            current: Arc::downgrade(&host),
            stopped,
        });
        let hello = host.request("hello", Value::Null).await?;
        if !crate::profile::supported_pair(&hello) {
            return Err(io::Error::other("unexpected desktop Cordis release"));
        }
        Ok(host)
    }
}

impl DesktopShared {
    pub(crate) fn services(&self) -> &crate::desktop_graph::Graph {
        &self.graph
    }
    pub(crate) fn profile_dir(&self) -> &Path {
        &self.profile
    }

    // Derive both paths from the locked executable. Neither the Client nor
    // profile settings can substitute another program or a shell command.
    pub(crate) fn package_runtime(&self) -> io::Result<Value> {
        let root = crate::executor::desktop_root(&self.executable)?.join("resources/runtime");
        let pnpm_mjs = root.join("primary-runtime/dependencies/pnpm/bin/pnpm.mjs");
        let pnpm_cjs = root.join("primary-runtime/dependencies/pnpm/bin/pnpm.cjs");
        let pnpm = if pnpm_mjs.is_file() {
            pnpm_mjs
        } else if pnpm_cjs.is_file() {
            pnpm_cjs
        } else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let bin = if crate::executor::embedded_node_worker().is_some() {
            if let Some(shim) = self.node_shim.get() {
                shim.0.clone()
            } else {
                let dir = std::env::temp_dir().join(format!(
                    "dshr-node-shim-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&dir)?;
                std::fs::write(
                    dir.join("node.cmd"),
                    "@echo off\r\n\"%DSH_DESKTOP_NODE_EXECUTABLE%\" --internal-node-worker %*\r\n",
                )?;
                std::fs::write(
                    dir.join("node"),
                    "#!/bin/sh\nexec \"$DSH_DESKTOP_NODE_EXECUTABLE\" --internal-node-worker \"$@\"\n",
                )?;
                let _ = self.node_shim.set(TempShim(dir));
                self.node_shim
                    .get()
                    .ok_or_else(|| io::Error::other("node shim unavailable"))?
                    .0
                    .clone()
            }
        } else {
            root.join("bin")
        };
        Ok(serde_json::json!({"pnpm": pnpm, "bin": bin}))
    }

    pub(crate) fn has_primary_runtime(&self) -> bool {
        crate::executor::desktop_root(&self.executable)
            .is_ok_and(|root| root.join("resources/runtime/primary-runtime").is_dir())
    }

    fn registration(&self, plan: &Value, op: &str, args: Value) -> io::Result<Value> {
        let token = plan["token"].as_str().ok_or(io::ErrorKind::InvalidInput)?;
        let mut leases = self.leases.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
        match op {
            "profile/bind" => leases.bind(plan, args),
            "profile/mounted" => leases.ready(token),
            "profile/unmount" => Ok(leases.release(token)),
            _ => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    pub(crate) async fn mount(&self, plan: &Value) -> io::Result<Value> {
        self.request_with_callback(
            "profile/acquire",
            plan.clone(),
            Duration::from_secs(30),
            &mut |op, args| match op {
                "profile/bind" | "profile/mounted" => self.registration(plan, op, args),
                _ => Err(io::ErrorKind::PermissionDenied.into()),
            },
        )
        .await
    }

    // Once begun, release must finish even if the caller cancels close().
    pub(crate) fn unmount(
        self: Arc<Self>,
        token: String,
    ) -> io::Result<tokio::task::JoinHandle<io::Result<Value>>> {
        let runtime = IO.as_ref().map_err(|e| io::Error::other(e.to_string()))?;
        Ok(runtime.spawn(async move {
            let plan = serde_json::json!({"token":token});
            self.request_with_callback(
                "profile/release",
                plan.clone(),
                Duration::from_secs(30),
                &mut |op, args| match op {
                    "profile/unmount" => self.registration(&plan, op, args),
                    _ => Err(io::ErrorKind::PermissionDenied.into()),
                },
            )
            .await
        }))
    }

    pub(crate) async fn request(&self, op: &'static str, args: Value) -> io::Result<Value> {
        self.transport
            .dispatch::<fn(&str, Value) -> io::Result<Value>>(
                op,
                args,
                Some(Duration::from_secs(30)),
                None,
            )
            .await
    }

    pub(crate) async fn request_with_callback(
        &self,
        op: &'static str,
        args: Value,
        deadline: Duration,
        callback: &mut crate::executor::Callback<'_>,
    ) -> io::Result<Value> {
        self.transport
            .dispatch(op, args, Some(deadline), Some(callback))
            .await
    }

    pub(crate) fn stream(
        self: &Arc<Self>,
        lease: Arc<crate::DesktopRemote>,
        args: Value,
    ) -> io::Result<DesktopStream> {
        let runtime = IO.as_ref().map_err(|e| io::Error::other(e.to_string()))?;
        let host = self.clone();
        let (send, items) = tokio::sync::mpsc::channel(32);
        let task = runtime.spawn(async move {
            let _lease = lease;
            host.transport
                .dispatch(
                    "profile/stream",
                    args,
                    None,
                    Some(&mut |op: &str, data| {
                        if op != "stream/item" {
                            return Err(io::ErrorKind::PermissionDenied.into());
                        }
                        // Never block the shared IPC thread on a slow consumer.
                        send.try_send(data)
                            .map_err(|_| io::Error::other("desktop stream overrun"))?;
                        Ok(Value::Null)
                    }),
                )
                .await?;
            Ok(())
        });
        Ok(DesktopStream {
            items,
            task: Some(task),
        })
    }

    pub(crate) async fn subscribe(
        &self,
        args: Value,
        callback: &mut crate::shared_transport::Callback<'_>,
    ) -> io::Result<Value> {
        self.transport
            .dispatch(
                "profile/subscribe",
                args.clone(),
                None,
                Some(&mut |op: &str, data| match op {
                    "profile/bind" | "profile/mounted" => self.registration(&args, op, data),
                    _ => callback(op, data),
                }),
            )
            .await
    }

    pub(crate) fn dispose(self: Arc<Self>, op: &'static str, args: Value) {
        if let Ok(runtime) = IO.as_ref() {
            runtime.spawn(async move {
                let _ = self.request(op, args).await;
            });
        }
    }
}

/// The pump lives on the shared transport runtime even when a view receives
/// consecutive items on different short-lived runtimes.
pub struct DesktopStream {
    items: tokio::sync::mpsc::Receiver<Value>,
    task: Option<tokio::task::JoinHandle<io::Result<()>>>,
}

impl DesktopStream {
    pub async fn cancel(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }

    pub async fn next(&mut self) -> io::Result<Option<Value>> {
        if let Some(value) = self.items.recv().await {
            return Ok(Some(value));
        }
        if let Some(task) = self.task.as_mut() {
            let outcome = task.await;
            self.task = None;
            outcome??;
        }
        Ok(None)
    }
}

impl Drop for DesktopStream {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            // Dropping the dispatch future sends cancellation for this id only.
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DesktopFileAction, DesktopFileSearch};
    use serde_json::json;

    #[test]
    #[ignore = "requires pinned Windows Desktop"]
    fn installed_shared_desktop_services() -> io::Result<()> {
        let core = PluginRuntime::new(&[
            "agents",
            "sessions",
            "sessionController",
            "sessionPersistence",
            "sessionTitle",
            "agentPresets",
        ])?;
        let exe = PathBuf::from(std::env::var_os("DSHR_LOCKED_DESKTOP_TEST").unwrap());
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let home = std::env::temp_dir().join(format!(
            "dshr-shared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let profile = home.join("official-desktop");
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
        };
        let first = runtime()?.block_on(DesktopFileSearch::open(
            core.clone(),
            &exe,
            &profile,
            &root.join("src"),
            json!({}),
        ))?;
        runtime()?.block_on(async {
            let a = core.acquire(&exe, &profile).await?;
            let pid = a.transport.pid().unwrap();
            eprintln!("Desktop shared child PID {pid}");
            assert!(core.acquire(&exe, &root).await.is_err());
            // A tool scope shares the process with the file service. Load
            // overlapping graphs, then check the actual DI service lifetime.
            use crate::desktop_profile::DesktopProfile;
            let missing = json!({"token":"missing","services":["tools"],"imports":[],
                "grants":[{"id":"tools","name":"@deepseek-ai/dsh-tools","provides":"tools","required":true}]});
            assert!(a.mount(&missing).await.is_err());
            let owner = DesktopProfile::acquire(core.clone(), &exe, &home, &["tools"]).await?;
            let peer = DesktopProfile::acquire(core.clone(), &exe, &home, &["tools"]).await?;
            // The executor cannot decide to mount without a Core callback.
            assert!(a.request("profile/acquire", json!({
                "token":"ungranted","services":["tools"],"imports":[],
                "grants":core.graph.resolve(&home,&["tools"])?.grants
            })).await.is_err());
            owner.close().await?;
            let activated = a.request("profile/active", Value::Null).await?;
            let expected = json!(["session-data-persisted","session-projection","system-prompt","tools","tool-registry-native","timeout-policy"]);
            assert_eq!(activated, expected);
            let models = crate::DesktopRemote::open(
                core.clone(), &exe, &home, &["credentialsController", "llm"], vec![],
            ).await?;
            assert!(models.call("credentials", "resolve", vec![json!("DSHR_TEST_KEY")]).await.is_err());
            let info = models.call("credentialsController", "describe", vec![json!(["DSHR_TEST_KEY"])]).await?;
            assert_eq!(info["value"]["DSHR_TEST_KEY"]["configured"], false, "{info}");
            for method in ["listProviders", "listConfigurableProviders"] {
                let providers = models.call("llm", method, vec![]).await?;
                assert_eq!(providers["ok"], true, "{providers}");
                assert!(providers["value"].as_array().unwrap().iter().any(|row|
                    row["id"] == "deepseek-official" || row["settingsNs"] == "llm-deepseek"
                ));
            }
            models.close().await?;
            let account = Arc::new(crate::DesktopRemote::open(
                core.clone(), &exe, &home, &["deepseekAccount"], vec![],
            ).await?);
            let service = "deepseekAccount";
            assert!(account.call(service, "watch", vec![]).await.is_err());
            let mut wrong_mode = account.stream(service, "getState", vec![])?;
            assert!(wrong_mode.next().await.is_err());
            let mut updates = account.stream(service, "watch", vec![])?;
            let first_update = tokio::time::timeout(Duration::from_secs(5), updates.next()).await
                .map_err(|_| io::ErrorKind::TimedOut)??.unwrap();
            let state = account.call(service, "getState", vec![]).await?;
            assert_eq!(state["ok"], true);
            assert_eq!(first_update["state"], state["value"]);
            assert_eq!(first_update["type"], "snapshot");
            assert_eq!(state["value"]["status"], "signed-out");
            drop(updates);
            assert_eq!(account.call(service, "getState", vec![]).await?, state);
            drop(account);
            tokio::time::timeout(Duration::from_secs(5), async {
                while a.request("profile/active", Value::Null).await? != activated {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Ok::<_, io::Error>(())
            }).await.map_err(|_| io::ErrorKind::TimedOut)??;
            // Two panel queries share this executor but never each other's
            // writable scratch profile or the tools owner's loader.
            let registrations = crate::DesktopRegistrations::open(core.clone(), &exe, &home).await?;
            assert!(DesktopProfile::acquire(core.clone(), &exe, &home, &["pluginManager"]).await.is_err());
            let (inventory, other, forms) = tokio::join!(
                registrations.inventory(),
                registrations.inventory(),
                registrations.settings(&[
                    ("agent-loop", "@deepseek-ai/dsh-agent-loop"),
                    ("mcp-manager", "@deepseek-ai/dsh-mcp-manager"),
                    ("ui-theme", "@deepseek-ai/dsh-client-ui-theme"),
                ], None),
            );
            let forms = forms?;
            assert_eq!(forms.as_array().unwrap().len(), 3);
            assert_eq!(forms[2]["value"]["fontSize"], 14);
            let inventory = inventory?;
            assert_eq!(inventory["selection"], other?["selection"]);
            assert!(registrations.prepare_activation("missing", "missing", false, "").await.is_err());
            assert_eq!(inventory["selection"], registrations.inventory().await?["selection"]);
            assert_eq!(a.request("profile/active", Value::Null).await?, activated);
            assert_eq!(a.transport.pid(), Some(pid));
            drop(registrations);
            // Another owner's live dependency must not make an incomplete plan valid.
            assert!(a.mount(&missing).await.is_err());
            assert!(a.mount(&json!({"token":"empty","grants":[],"services":["tools"],"imports":[]})).await.is_err());
            for forbidden in ["agents", "sessions", "sessionController", "sessionPersistence"] {
                assert!(DesktopProfile::acquire(core.clone(), &exe, &home, &[forbidden]).await.is_err());
            }
            peer.close().await?;
            assert_eq!(a.request("profile/active", Value::Null).await?, json!([]));
            assert!(!profile.exists());
            // A revoked registration cannot be revived by restoring the file.
            // Fresh callers can load it after the old owner has released it.
            let request = || json!({"session":"one","operation":"catalog","workspace":root});
            let deadline = Duration::from_secs(10);
            {
                let owner = crate::ToolWorker::for_desktop_scope(core.clone(), &exe, &profile, deadline)?;
                let peer = crate::ToolWorker::for_desktop_scope(core.clone(), &exe, &profile, deadline)?;
                let left = owner.connect().await?;
                let right = peer.connect().await?;
                assert_eq!((left.pid(), right.pid()), (pid, pid));
                let adapter = r#"
                    export function createSkillHandlers(ctx) {
                      let id, rest;
                      return {
                        async handle(op, input, callback) {
                          if (op === 'skills/open') return id = input;
                          if (op === 'response-next') return { part:rest, more:false };
                          if (input.wait) await new Promise(done => setTimeout(done, 200));
                          const result = JSON.stringify(await callback('probe', id));
                          rest = result.slice(2);
                          return { part:result.slice(0, 2), more:true };
                        },
                        dispose: () => ctx.fiber.dispose()
                      };
                    }"#;
                for (scope, name) in [(&left,"first"),(&right,"second")] {
                    assert_eq!(scope.request("skills/open", json!({"adapter":adapter,"settings":name})).await?, name);
                }
                let mut echo = |_: &str, value: Value| Ok(value);
                let large = "测试😄".repeat(100_000);
                let mut respond = |_: &str, value: Value| {
                    assert_eq!(value, "second");
                    Ok(json!(large))
                };
                let (slow, ready) = tokio::join!(
                    tokio::time::timeout(Duration::from_millis(25), left.request_paged("skills/list", json!({"wait":true}), Some(&mut echo))),
                    right.request_paged("skills/list", json!({}), Some(&mut respond))
                );
                assert!(slow.is_err());
                assert!(!left.is_alive().await);
                assert_eq!(ready?, large);
                assert_eq!(right.request_paged("skills/list", json!({}), Some(&mut echo)).await?, "second");
                peer.shutdown().await;
                assert!(!right.is_alive().await);
            }
            let tools = crate::DesktopMcp::open(core.clone(), &exe, &home, "one").await?;
            let catalog = tools.request(request(), deadline).await?;
            assert_eq!(catalog["definitions"], json!([]));
            std::fs::create_dir_all(&profile)?;
            let patch = profile.join("cordis.patch.yml");
            std::fs::write(&patch, "- id: mcp-manager\n  disabled: true\n")?;
            assert!(tools.request(request(), deadline).await.is_err());
            assert!(crate::DesktopMcp::open(core.clone(), &exe, &home, "two").await.is_err());
            std::fs::remove_file(&patch)?;
            assert!(tools.request(request(), deadline).await.is_err());
            tools.close().await;
            // A patch cannot borrow sessions from an overlapping service graph.
            std::fs::write(&patch, "- id: tools\n  inject: [sessions]\n")?;
            assert!(crate::DesktopMcp::open(core.clone(), &exe, &home, "two").await.is_err());
            assert_eq!(a.request("profile/active", Value::Null).await?, json!([]));
            std::fs::remove_file(&patch)?;
            let fresh = crate::DesktopMcp::open(core.clone(), &exe, &home, "one").await?;
            assert_eq!(fresh.request(request(), deadline).await?, catalog);
            let custom = r#"
- id: agent-preset-registry
  config: { default: custom }
- insert:
    - id: custom-entry
      name: '@deepseek-ai/dsh-agent-preset'
      config:
        id: custom
        plugins:
          - id: tool-schedule
            name: '@deepseek-ai/dsh-tool-schedule'
            disabled: false
"#;
            std::fs::write(&patch, custom)?;
            let timer = crate::DesktopSchedule::open(core.clone(), &exe, &home).await?;
            let mut receive = |_: &str, _: Value| Ok(Value::Null);
            tokio::select! {
                result = timer.listen(&mut receive) => {
                    return Err(result.err().unwrap_or_else(|| io::Error::other("subscription ended early")));
                }
                result = async {
                    let (scheduled, managed) = tokio::join!(
                        timer.request(json!({"operation":"catalog","includeSchedule":true,"preset":"standard"})),
                        fresh.request(request(), deadline)
                    );
                    assert_eq!(scheduled?["definitions"].as_array().unwrap().len(), 4);
                    assert_eq!(managed?, catalog);
                    let view = crate::DesktopRegistrations::open(core.clone(), &exe, &home).await?;
                    assert!(view.inventory().await?["plugins"].is_array());
                    assert_eq!(fresh.request(request(), deadline).await?, catalog);
                    let lookup = |preset: Option<&str>| timer.request(json!({
                        "operation":"catalog","includeSchedule":true,"preset":preset
                    }));
                    for preset in [None, Some("custom")] {
                        assert_eq!(lookup(preset).await?["definitions"].as_array().unwrap().len(), 4);
                    }
                    for preset in ["minimal", "unknown"] {
                        assert_eq!(lookup(Some(preset)).await?["definitions"], json!([]));
                    }
                    let duplicate = crate::DesktopSchedule::open(core.clone(), &exe, &home).await?;
                    let failed = duplicate.listen(&mut |_, _| Ok(Value::Null)).await;
                    assert!(failed.unwrap_err().to_string().contains("already active"));
                    duplicate.close().await?;
                    std::fs::write(&patch, custom.replace("disabled: false", "disabled: true"))?;
                    assert!(lookup(Some("custom")).await.is_err());
                    std::fs::write(&patch, custom)?;
                    assert!(lookup(Some("custom")).await.is_err());
                    Ok::<_,io::Error>(())
                } => result?,
                _ = tokio::time::sleep(deadline) => panic!("shared service timeout"),
            }
            timer.close().await?;
            std::fs::remove_file(&patch)?;
            assert_eq!(fresh.request(request(), deadline).await?, catalog);
            for service in ["schedule", "agents", "sessions", "sessionController", "sessionPersistence"] {
                assert!(DesktopProfile::acquire(core.clone(), &exe, &home, &[service]).await.is_err());
            }
            fresh.close().await;
            assert_eq!(a.request("profile/active", Value::Null).await?, json!([]));
            let other = DesktopFileSearch::open(
                core.clone(),
                &exe,
                &profile,
                &root.join("../desktop/src").canonicalize()?,
                json!({}),
            )
            .await?;
            let file = root
                .parent()
                .unwrap()
                .join(r"agent-core\src\fs_search\read-language-license.txt");
            let (left, right, apps) = tokio::join!(
                first.list("desktop_shared"),
                other.list("desktop_shared"),
                DesktopFileAction::Applications.run(core.clone(), &exe, &profile, &file)
            );
            assert!(left?.to_string().contains("desktop_shared.rs"));
            assert!(!right?.to_string().contains("desktop_shared.rs"));
            match apps {
                Ok(value) => assert!(value.is_array()),
                Err(e) if e.to_string().contains("HRESULT E_FAIL") => {
                    eprintln!("Windows Shell association enumeration unavailable, checking failure isolation");
                }
                Err(e) => return Err(e),
            }
            let logs = vec![json!({"header":{"id":"scope"},"events":[]})];
            let mut chunks = 0;
            crate::export_desktop_session(core.clone(), &exe, &home, logs, false, |_| {
                chunks += 1;
                Ok(())
            })
            .await?;
            assert!(chunks > 0);
            first.close().await;
            assert!(first.list("").await.is_err());
            assert!(
                other
                    .list("conversation")
                    .await?
                    .to_string()
                    .contains("conversation.rs")
            );
            assert_eq!(
                core.acquire(&exe, &profile)
                    .await?
                    .transport
                    .pid(),
                Some(pid)
            );
            drop(other);
            drop(a);
            let mut slot = core.slot.lock().await;
            tokio::time::timeout(Duration::from_secs(8), &mut slot.as_mut().unwrap().stopped)
                .await
                .unwrap()
                .unwrap();
            *slot = None;
            eprintln!("Desktop shared child PID {pid} reaped");
            Ok(())
        })
    }
}
