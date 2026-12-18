use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use dshr_plugin_host::{Dependency, PluginHost, TitleProviderSettings, TitleSettings};
use serde_json::{Value, json};

use crate::title_checkpoint::{current_title, human_title_input, title_input};
use crate::{Cancellation, Session, SessionTitle, invalid, title_text};

/// Configuration of title behavior for one resolved DSH profile.
pub struct SessionTitles {
    settings: TitleSettings,
    provider: Option<TitleProvider>,
}

struct TitleProvider {
    settings: TitleProviderSettings,
    runtime: TitleRuntime,
}

enum TitleRuntime {
    Node(PathBuf),
    Desktop {
        home: PathBuf,
        executable: PathBuf,
        key: Option<String>,
        tasks: Arc<DesktopTitleTasks>,
    },
}

pub struct DesktopTitleTasks {
    stop: Cancellation,
    pending: Arc<Mutex<PendingTitles>>,
    publish: Arc<dyn Fn(DesktopTitleUpdate) + Send + Sync>,
}

type TitleScope = (PathBuf, String);
type PendingTitles = HashMap<TitleScope, (u64, Cancellation)>;

struct DesktopTitleTask {
    scope: TitleScope,
    prompt: u64,
    stop: Cancellation,
    pending: Arc<Mutex<PendingTitles>>,
}

impl Drop for DesktopTitleTask {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock()
            && pending
                .get(&self.scope)
                .is_some_and(|(prompt, _)| *prompt == self.prompt)
        {
            pending.remove(&self.scope);
        }
    }
}

pub struct DesktopTitleUpdate {
    pub workspace: PathBuf,
    pub session_id: String,
    pub title: SessionTitle,
}

impl DesktopTitleTasks {
    pub fn new(publish: impl Fn(DesktopTitleUpdate) + Send + Sync + 'static) -> Self {
        Self {
            stop: Cancellation::default(),
            pending: Default::default(),
            publish: Arc::new(publish),
        }
    }

    fn start(&self, scope: TitleScope, prompt: u64, timeout: Duration) -> Option<DesktopTitleTask> {
        let stop = self.stop.child().limited(timeout).ok()?;
        let mut pending = self.pending.lock().ok()?;
        if pending
            .get(&scope)
            .is_some_and(|(previous, _)| *previous >= prompt)
        {
            return None;
        }
        if let Some((_, previous)) = pending.insert(scope.clone(), (prompt, stop.clone())) {
            previous.cancel();
        }
        Some(DesktopTitleTask {
            scope,
            prompt,
            stop,
            pending: Arc::clone(&self.pending),
        })
    }

    fn supersede(&self, workspace: &Path, id: &str, prompt: u64) {
        if let Ok(mut pending) = self.pending.lock() {
            let scope = (workspace.to_owned(), id.to_owned());
            if let Some((previous, stop)) = pending.get(&scope)
                && *previous < prompt
            {
                stop.cancel();
                pending.remove(&scope);
            }
        }
    }
}

impl Drop for DesktopTitleTasks {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

struct TitleCheckpoint {
    events: Vec<Value>,
    saved: mpsc::Sender<io::Result<Option<SessionTitle>>>,
}

#[derive(Clone, Copy)]
struct TitleRevision {
    title_seq: Option<u64>,
    prompt_seq: Option<u64>,
}

struct ReleaseTitleLease(Cancellation);

impl Drop for ReleaseTitleLease {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl SessionTitles {
    pub fn new(
        settings: TitleSettings,
        provider: Option<(PathBuf, TitleProviderSettings)>,
    ) -> Self {
        Self {
            settings,
            provider: provider.map(|(installation, settings)| TitleProvider {
                settings,
                runtime: TitleRuntime::Node(installation),
            }),
        }
    }

    pub(crate) fn desktop(
        settings: TitleSettings,
        home: &Path,
        executable: &Path,
        provider: TitleProviderSettings,
        key: Option<String>,
        tasks: Arc<DesktopTitleTasks>,
    ) -> Self {
        Self {
            settings,
            provider: Some(TitleProvider {
                settings: provider,
                runtime: TitleRuntime::Desktop {
                    home: home.into(),
                    executable: executable.into(),
                    key,
                    tasks,
                },
            }),
        }
    }

    pub(crate) fn prepare(
        &self,
        session: &Session,
        from: usize,
        first_attempt: bool,
    ) -> (Option<Value>, bool) {
        let events = session.events();
        let experimental = self
            .provider
            .as_ref()
            .is_some_and(|provider| provider.settings.all_prompts());
        if !experimental && (!first_attempt || session.has_title()) {
            return (None, false);
        }
        let new_prompt = last_human_prompt(&events[from..]);
        if experimental {
            let Some(new_prompt) = new_prompt else {
                return (None, false);
            };
            if let Some(TitleProvider {
                runtime: TitleRuntime::Desktop { tasks, .. },
                ..
            }) = self.provider.as_ref()
            {
                tasks.supersede(session.workspace(), session.id(), new_prompt);
            }
        }
        let mut messages = events.iter().filter_map(human_title_input);
        let Some((seq, _, cleaned)) = messages.next() else {
            return (None, false);
        };
        let (words, bytes) = self.settings.fallback_limits();
        let title = title_text::fallback(&cleaned, words, bytes);
        let fallback = (!session.has_title() && !title.is_empty()).then(|| {
            json!({"type": "session/title", "data": {
                "title": title, "messageSeqs": [seq], "source": {"kind": "fallback"}
            }})
        });
        let generate = self.provider.as_ref().is_some_and(|provider| {
            let provider = &provider.settings;
            let config = events
                .iter()
                .rev()
                .find(|event| event["type"] == "request/header")
                .map_or(&Value::Null, |event| &event["data"]["header"]["config"]);
            let route = provider.route(config);
            route["provider"] == "deepseek-official"
                && route["model"].is_string()
                && if experimental {
                    current_title(events)
                        .is_none_or(|title| title["data"]["source"]["kind"] != "user")
                } else {
                    events
                        .iter()
                        .rev()
                        .find(|event| {
                            event["type"] == "user/message"
                                && event["data"]["source"]["kind"] == "user"
                        })
                        .is_some_and(|event| event["seq"] == seq)
                        && messages.next().is_none()
                        && session.header()["isSeeded"] != true
                        && session.header()["origin"] != "subagent"
                }
                && title_input(events, experimental, provider.max_input_bytes()).is_some()
        });
        (fallback, generate)
    }

    /// Give the auxiliary title call the active write lease while the primary
    /// stream reads an immutable snapshot. The primary stream bounds its lifetime.
    pub(crate) fn concurrent<T>(
        &self,
        session: &mut Session,
        stream: impl FnOnce(&[Value], &std::path::Path, &str, &Value) -> T,
    ) -> T {
        let provider = self.provider.as_ref().expect("title provider is eligible");
        if let TitleRuntime::Desktop {
            home,
            executable,
            key,
            tasks,
        } = &provider.runtime
        {
            return self.concurrent_desktop(
                session,
                &provider.settings,
                home,
                executable,
                key.as_deref(),
                tasks,
                stream,
            );
        }
        let snapshot = session.events().to_vec();
        let workspace = session.workspace().to_owned();
        let id = session.id().to_owned();
        let header = session.shared_header();
        let stop = Cancellation::default();
        thread::scope(|scope| {
            let task = thread::Builder::new()
                .name("dshr-title".into())
                .spawn_scoped(scope, || {
                    if self.generate(session, &stop).is_err() && !stop.is_cancelled() {
                        eprintln!(
                            "dshr: session title generation failed; keeping the current title"
                        );
                    }
                });
            let result = stream(&snapshot, &workspace, &id, &header);
            stop.cancel();
            if let Ok(task) = task {
                let _ = task.join();
            }
            result
        })
    }

    fn generate(&self, session: &mut Session, stop: &Cancellation) -> io::Result<()> {
        stop.check()?;
        let TitleProvider {
            runtime: TitleRuntime::Node(installation),
            settings,
        } = self.provider.as_ref().expect("title provider is eligible")
        else {
            return Err(invalid("expected the CLI title provider"));
        };
        let operation_start = session.events().len();
        let input = json!({"header": session.header(), "events": session.events()});
        drive_title(
            PluginHost::for_title_provider(crate::runtime::root(), installation, settings),
            self.settings,
            input,
            settings,
            stop,
            |start, events| {
                stop.check()?;
                session.commit_title_provider_checkpoint(
                    start,
                    events,
                    operation_start,
                    self.settings.max_title_bytes(),
                    settings,
                )
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn concurrent_desktop<T>(
        &self,
        session: &mut Session,
        provider: &TitleProviderSettings,
        home: &Path,
        executable: &Path,
        key: Option<&str>,
        tasks: &DesktopTitleTasks,
        stream: impl FnOnce(&[Value], &Path, &str, &Value) -> T,
    ) -> T {
        let snapshot = Arc::new(session.events().to_vec());
        let header = session.shared_header();
        let workspace = session.workspace().to_owned();
        let id = session.id().to_owned();
        let Some(prompt) = last_human_prompt(&snapshot) else {
            return stream(&snapshot, &workspace, &id, &header);
        };
        let revision = TitleRevision {
            title_seq: current_title(&snapshot).and_then(|title| title["seq"].as_u64()),
            prompt_seq: provider.all_prompts().then_some(prompt),
        };
        let Ok(location) = session.desktop_background_location() else {
            return stream(&snapshot, &workspace, &id, &header);
        };
        let (send, receive) = mpsc::channel::<TitleCheckpoint>();
        let Some(task) = tasks.start((workspace.clone(), id.clone()), prompt, provider.timeout())
        else {
            return stream(&snapshot, &workspace, &id, &header);
        };
        let stop = task.stop.clone();
        let lease_stop = stop.clone();
        let publish = Arc::clone(&tasks.publish);
        let settings = self.settings;
        let title_input = json!({"header": header, "events": snapshot.as_ref()});
        let title_snapshot = Arc::clone(&snapshot);
        let task_workspace = workspace.clone();
        let task_id = id.clone();
        let home = home.to_owned();
        let executable = executable.to_owned();
        let key = key.map(str::to_owned);
        let provider = provider.clone();
        let worker = thread::Builder::new()
            .name("dshr-desktop-title".into())
            .spawn(move || {
                let _task = task;
                let work = || -> io::Result<()> {
                    let host = PluginHost::for_desktop_title_provider(
                        crate::runtime::root(),
                        &executable,
                        &provider,
                        key,
                    )?;
                    let mut written = Vec::new();
                    drive_title(
                        host,
                        settings,
                        title_input,
                        &provider,
                        &stop,
                        |start, events| {
                            stop.check()?;
                            if TitleSettings::desktop_profile(&home)? != Some(settings)
                                || !provider.still_selected(&home)?
                            {
                                return Err(io::Error::new(
                                    io::ErrorKind::Interrupted,
                                    "the title provider changed",
                                ));
                            }
                            if start != (title_snapshot.len() + written.len()) as u64 {
                                return Err(invalid("invalid Desktop title provider position"));
                            }
                            for (index, event) in events.iter().enumerate() {
                                crate::session::validate_checkpoint_envelope(
                                    event,
                                    start + index as u64,
                                )?;
                                crate::title_checkpoint::validate(
                                    &title_snapshot,
                                    written.iter().chain(&events[..index]),
                                    event,
                                    settings.max_title_bytes(),
                                    &provider,
                                )?;
                            }
                            let (saved, acknowledgement) = mpsc::channel();
                            let _ = send.send(TitleCheckpoint {
                                events: events.clone(),
                                saved,
                            });
                            let title = match acknowledgement.recv() {
                                Ok(result) => result?,
                                Err(_) => loop {
                                    stop.check()?;
                                    match Session::open_existing(location.clone()) {
                                        Ok(mut session) => {
                                            break commit_desktop_title(
                                                &mut session,
                                                revision,
                                                &events,
                                                &stop,
                                            )?;
                                        }
                                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                            thread::sleep(Duration::from_millis(20))
                                        }
                                        Err(error) => return Err(error),
                                    }
                                },
                            };
                            if let Some(title) = title {
                                publish(DesktopTitleUpdate {
                                    workspace: task_workspace.clone(),
                                    session_id: task_id.clone(),
                                    title,
                                });
                            }
                            written.extend(events);
                            Ok((title_snapshot.len() + written.len()) as u64)
                        },
                    )
                };
                if let Err(error) = work()
                    && !stop.is_cancelled()
                    && error.kind() != io::ErrorKind::Interrupted
                {
                    eprintln!(
                        "dshr: Desktop session title generation ended without a new title: {error}"
                    );
                }
            });
        if worker.is_err() {
            return stream(&snapshot, &workspace, &id, &header);
        }
        thread::scope(|scope| {
            let release = ReleaseTitleLease(Cancellation::default());
            let released = release.0.clone();
            scope.spawn(move || {
                while !released.is_cancelled() {
                    match receive.recv_timeout(Duration::from_millis(10)) {
                        Ok(batch) => {
                            let _ = batch.saved.send(commit_desktop_title(
                                session,
                                revision,
                                &batch.events,
                                &lease_stop,
                            ));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
            let result = stream(&snapshot, &workspace, &id, &header);
            drop(release);
            result
        })
    }
}

fn commit_desktop_title(
    session: &mut Session,
    revision: TitleRevision,
    events: &[Value],
    stop: &Cancellation,
) -> io::Result<Option<SessionTitle>> {
    stop.check()?;
    let log = session.events();
    if current_title(log).and_then(|title| title["seq"].as_u64()) != revision.title_seq
        || revision
            .prompt_seq
            .is_some_and(|prompt| last_human_prompt(log) != Some(prompt))
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "a newer session title or prompt superseded generation",
        ));
    }
    let drafts = events
        .iter()
        .map(|event| json!({"type": event["type"], "data": event["data"]}))
        .collect();
    let title = session
        .commit(drafts)?
        .iter()
        .find_map(SessionTitle::from_event);
    session.flush()?;
    Ok(title)
}

fn drive_title(
    mut host: PluginHost,
    config: TitleSettings,
    input: Value,
    settings: &TitleProviderSettings,
    stop: &Cancellation,
    persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let work = async {
            for dependency in Dependency::ALL {
                host.set_dependency(dependency, true).await?;
            }
            host.mount_title_configured(config).await?;
            host.connect().await?;
            host.refresh_title_with_provider(input, settings, persist)
                .await
                .map(|_| ())
        };
        let result = tokio::select! {
            result = work => result,
            _ = stop.cancelled() => return host.cancel_title_worker().await,
        };
        let shutdown = host.shutdown().await;
        result.and(shutdown)
    })
}

fn last_human_prompt(events: &[Value]) -> Option<u64> {
    events
        .iter()
        .rev()
        .find_map(human_title_input)
        .map(|(seq, _, _)| seq)
}
