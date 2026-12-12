use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use dshr_agent_core::Cancellation;
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

use crate::{
    compatibility_host::{
        HostFrame, desktop_installation, desktop_node, prepare_bridge, stop_child,
    },
    ui_preferences::UiPreferences,
    web_compat::host_url,
};

pub(crate) struct SidebarSelection {
    pub(crate) id: String,
    pub(crate) workspace: PathBuf,
    pub(crate) attach_blank_workspace: bool,
}

pub(crate) enum SidebarHostEvent {
    Ready(Url),
    Activated {
        id: String,
        session_id: String,
        error: Option<String>,
    },
    Failed(String),
    UiPreferences(UiPreferences),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Frame {
    Ready {
        url: String,
    },
    SidebarOnline,
    UiSettingsChanged,
    SidebarActivated {
        id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
        error: Option<String>,
    },
    BridgeAttached {
        id: String,
        error: Option<String>,
    },
    Fatal {
        message: String,
    },
    #[serde(other)]
    Other,
}

pub(crate) struct SidebarHost {
    pub(super) shared: SharedHost,
    pub(super) preset_changes: Receiver<()>,
    shutdown: Cancellation,
    pub(crate) finished: Receiver<()>,
}

enum Command {
    Select(String, SidebarSelection),
    Attach(
        String,
        Value,
        Vec<Arc<dshr_session_log::SessionLog>>,
        mpsc::Sender<io::Result<HostFrame>>,
        Cancellation,
    ),
    Detach(String),
    Write(String, Value),
}

#[derive(Clone)]
pub(super) struct SharedHost {
    requests: mpsc::Sender<Command>,
    // Keep CEF data alive until the browser closes, even on a premature exit.
    _scratch: Arc<TempDir>,
}

impl SharedHost {
    #[cfg(test)]
    pub(super) fn scratch(&self) -> &Path {
        self._scratch.path()
    }

    fn send(&self, command: Command) -> io::Result<()> {
        self.requests
            .send(command)
            .map_err(|_| io::Error::other("官方插件 Host 已退出"))
    }

    pub(super) fn attach(
        &self,
        scope: String,
        config: Value,
        history: Vec<Arc<dshr_session_log::SessionLog>>,
        cancellation: Cancellation,
    ) -> io::Result<(mpsc::Receiver<io::Result<HostFrame>>, SharedWriter)> {
        let (send, frames) = mpsc::channel();
        self.send(Command::Attach(
            scope.clone(),
            config,
            history,
            send,
            cancellation,
        ))?;
        Ok((
            frames,
            SharedWriter {
                host: self.clone(),
                scope,
                bytes: Vec::new(),
            },
        ))
    }
}

pub(super) struct SharedWriter {
    host: SharedHost,
    scope: String,
    bytes: Vec<u8>,
}

impl Write for SharedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.extend(bytes);
        if self.bytes.last() == Some(&b'\n') {
            let frame = serde_json::from_slice(&self.bytes)?;
            self.bytes.clear();
            self.host.send(Command::Write(self.scope.clone(), frame))?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for SharedWriter {
    fn drop(&mut self) {
        let _ = self.host.send(Command::Detach(self.scope.clone()));
    }
}

struct Lane {
    send: mpsc::Sender<io::Result<HostFrame>>,
    cancellation: Cancellation,
    session: String,
    ready: bool,
    config: Option<Value>,
    history: Vec<Arc<dshr_session_log::SessionLog>>,
}

impl SidebarHost {
    #[cfg(test)]
    pub(crate) fn comparison(home: &Path) -> io::Result<(Self, Receiver<SidebarHostEvent>, PathBuf)> {
        SidebarHost::start(home, Vec::new())
    }

    pub(crate) fn start(
        data_home: &Path,
        closing: Vec<Receiver<()>>,
    ) -> io::Result<(Self, Receiver<SidebarHostEvent>, PathBuf)> {
        let scratch = data_home.join("compat-runtime");
        fs::create_dir_all(&scratch)?;
        let files = Arc::new(
            tempfile::Builder::new()
                .prefix("cef-sidebar-")
                .tempdir_in(scratch)?,
        );
        let browser_data = files.path().join("cef");
        let data_home = data_home.to_owned();
        let (requests, pending) = mpsc::channel();
        let (send, events) = async_channel::unbounded();
        let (complete, finished) = async_channel::bounded(1);
        let shutdown = Cancellation::default();
        let stop = shutdown.clone();
        let (changed, preset_changes) = async_channel::bounded(1);
        let shared = SharedHost {
            requests,
            _scratch: files.clone(),
        };
        thread::Builder::new()
            .name("dshr-sidebar-host".into())
            .spawn(move || {
                // Serialise only legacy views. Core turns never wait on CEF.
                let result = wait_for_close(&closing, &stop)
                    .and_then(|()| run(&files, &data_home, pending, &send, &stop, changed));
                if let Err(error) = result
                    && !stop.is_cancelled()
                {
                    let _ = send.try_send(SidebarHostEvent::Failed(error.to_string()));
                }
                stop.cancel();
                drop(complete);
            })?;
        Ok((
            Self {
                shared,
                preset_changes,
                shutdown,
                finished,
            },
            events,
            browser_data,
        ))
    }

    pub(crate) fn select(&self, id: String, session: SidebarSelection) -> io::Result<()> {
        self.shared.send(Command::Select(id, session))
    }

    pub(crate) fn stop(&self) {
        self.shutdown.cancel();
    }
}

fn wait_for_close(closing: &[Receiver<()>], stop: &Cancellation) -> io::Result<()> {
    while closing.iter().any(|done| !done.is_closed()) {
        stop.check()?;
        thread::sleep(Duration::from_millis(20));
    }
    stop.check()
}

#[test]
fn reopening_waits_for_all_previous_views_and_honours_cancellation() -> io::Result<()> {
    let (first, one) = async_channel::bounded(1);
    let (second, two) = async_channel::bounded(1);
    let closing = [one, two];
    drop(first);
    let timeout = Cancellation::with_timeout(Duration::from_millis(10))?;
    assert!(wait_for_close(&closing, &timeout).is_err());
    drop(second);
    assert!(wait_for_close(&closing, &timeout).is_err());
    wait_for_close(&closing, &Cancellation::default())
}

impl Drop for SidebarHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn prepare(home: &Path, data_home: &Path) -> io::Result<()> {
    let bridge = home.join("bridge");
    prepare_bridge(&bridge)?;
    let module = Url::from_file_path(bridge.join("host.mjs"))
        .map_err(|()| io::Error::other("无法定位侧栏 Host 模块"))?;
    let quote = |string: &str| serde_json::to_string(string).map_err(io::Error::from);
    let desktop_home = data_home.join("official-desktop");
    // Core owns the task table and MCP fleet, including while this view is open.
    // This overlay is private to the view. Never change the user's profile.
    let patch = format!(
        "- id: schedule\n  disabled: true\n- id: ui-schedule\n  disabled: true\n\
         - id: mcp-manager\n  disabled: true\n- id: mcp-resources\n  disabled: true\n\
         - id: session-persistence-jsonl\n  disabled: true\n\
         - id: attachment-local\n  config:\n    dshHome: {}\n\
         - id: storage-json\n  config:\n    root: {}\n\
         - id: credentials\n  config:\n    dshHome: {}\n\
         - id: ui-settings-models\n  config:\n    credentialOnboarding: false\n\
         - id: desktop-product-telemetry\n  disabled: true\n- insert:\n    - id: dshr-sidebar\n      name: {}\n",
        quote(&data_home.to_string_lossy())?,
        quote(&desktop_home.join("storages").to_string_lossy())?,
        quote(&desktop_home.to_string_lossy())?,
        quote(module.as_str())?,
    );
    fs::write(home.join("cordis.patch.yml"), patch)?;
    fs::write(
        bridge.join("host.mjs"),
        include_str!("../compat/sidebar-host.mjs"),
    )?;
    fs::write(
        bridge.join("client.js"),
        concat!(
            include_str!("../compat/client.js"),
            include_str!("../compat/sidebar-client.js"),
            include_str!("../compat/sidebar-preview.js"),
        ),
    )?;
    fs::write(
        bridge.join("package.json"),
        serde_json::to_vec(&json!({
            "name": "dshr-sidebar", "version": "0.1.0", "private": true,
            "exports": {"./client": "./client.js"},
            "dsh": {"client": {"platform": "web"}},
        }))?,
    )?;
    Ok(())
}

fn run(
    files: &TempDir,
    data_home: &Path,
    requests: mpsc::Receiver<Command>,
    events: &Sender<SidebarHostEvent>,
    shutdown: &Cancellation,
    changed: Sender<()>,
) -> io::Result<()> {
    let home = files.path().join("dsh");
    prepare(&home, data_home)?;
    let supervisor = files.path().join("host.mjs");
    fs::write(&supervisor, include_str!("../compat/host.mjs"))?;
    shutdown.check()?;
    let mut child = desktop_node(desktop_installation()?)
        .arg(supervisor)
        .arg(&home)
        .arg(
            data_home
                .join("official-desktop")
                .join("profiles")
                .join("desktop"),
        )
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = child.stdout.take().expect("piped sidebar Host stdout");
    let mut input = child.stdin.take().expect("piped sidebar Host stdin");
    let (send, frames) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut output = BufReader::new(output);
        loop {
            let mut line = String::new();
            match (&mut output).take(1024 * 1024).read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if send.send(serde_json::from_str::<Value>(&line)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let result = (|| {
        let mut ready = None;
        let mut online = false;
        let mut announced = false;
        let mut pending = None;
        let mut preferences = UiPreferences::load(data_home).ok();
        let mut lanes = HashMap::<String, Lane>::new();
        // A session id can be selected again before its previous lane finishes closing.
        // Only an acknowledgement for this attachment can release a pending selection.
        let mut active_lane: Option<String> = None;
        while !shutdown.is_cancelled() {
            match frames.recv_timeout(Duration::from_millis(30)) {
                Ok(frame) => {
                    let mut frame = frame?;
                    match serde_json::from_value::<Frame>(frame.clone())? {
                        Frame::Ready { url } => {
                            ready =
                                Some(host_url(&url).ok_or_else(|| {
                                    io::Error::other("官方侧栏返回了无效的本地地址")
                                })?)
                        }
                        Frame::SidebarOnline => online = true,
                        Frame::UiSettingsChanged => {
                            if let Ok(updated) = UiPreferences::load(data_home)
                                && preferences.as_ref() != Some(&updated)
                            {
                                preferences = Some(updated);
                                let _ = events.try_send(SidebarHostEvent::UiPreferences(updated));
                            }
                        }
                        Frame::SidebarActivated {
                            id,
                            session_id,
                            error,
                        } => {
                            let _ = events.try_send(SidebarHostEvent::Activated {
                                id,
                                session_id,
                                error,
                            });
                        }
                        Frame::BridgeAttached { id, error } => {
                            if active_lane.as_ref() == Some(&id)
                                && let Some(lane) = lanes.get_mut(&id)
                            {
                                if let Some(error) = error {
                                    if let Some((request, selection)) = pending.take_if(
                                        |(_, selection): &mut (String, SidebarSelection)| {
                                            lane.session == selection.id
                                        },
                                    ) {
                                        let _ = events.try_send(SidebarHostEvent::Activated {
                                            id: request,
                                            session_id: selection.id,
                                            error: Some(error.clone()),
                                        });
                                    }
                                    let _ = lane.send.send(Err(io::Error::other(error)));
                                } else if let Some(url) = &ready {
                                    if !lane.cancellation.is_cancelled() {
                                        lane.ready = true;
                                        let _ = lane.send.send(Ok(HostFrame::Ready {
                                            url: url.to_string(),
                                        }));
                                    }
                                }
                            }
                        }
                        Frame::Fatal { message } => return Err(io::Error::other(message)),
                        Frame::Other => {
                            let scope = frame
                                .as_object_mut()
                                .and_then(|frame| frame.remove("dshrScope"));
                            let kind = frame["type"].as_str();
                            // A legacy lane cannot submit, observe or own scheduled work.
                            if matches!(kind, Some("schedule" | "scheduleActive" | "scheduleChanged")) {
                                return Err(io::Error::other("旧侧栏尝试接管自动化任务"));
                            }
                            if scope.is_none() && kind == Some("presetCatalogChanged") {
                                let _ = changed.try_send(());
                                continue;
                            }
                            let session = frame["sessionId"].as_str();
                            let lane = scope
                                .as_ref()
                                .and_then(Value::as_str)
                                .and_then(|scope| lanes.get(scope))
                                .or_else(|| {
                                    if scope.is_none() {
                                        session.and_then(|id| {
                                            lanes.values().find(|lane| {
                                                lane.session == id
                                                    && lane.ready
                                                    && !lane.cancellation.is_cancelled()
                                            })
                                        })
                                    } else {
                                        None
                                    }
                                });
                            if let Some(lane) = lane {
                                let _ = lane
                                    .send
                                    .send(serde_json::from_value(frame).map_err(io::Error::from));
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("官方侧栏 Host 已退出"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for request in requests.try_iter() {
                match request {
                    Command::Select(id, session) => pending = Some((id, session)),
                    Command::Attach(id, config, history, send, cancellation) => {
                        if cancellation.is_cancelled() {
                            continue;
                        }
                        let session = config["sessionId"].as_str()
                            .ok_or_else(|| io::Error::other("missing sidebar session"))?.to_owned();
                        active_lane = Some(id.clone());
                        let lane = Lane {
                            send,
                            cancellation,
                            session,
                            ready: false,
                            config: Some(config),
                            history,
                        };
                        lanes.insert(id, lane);
                    }
                    Command::Detach(id) => {
                        if active_lane.as_ref() == Some(&id) {
                            active_lane = None;
                        }
                        if lanes.remove(&id).is_some() {
                            send_frame(&mut input, &json!({"type":"dshr:compat-detach", "id":id}))?;
                        }
                    }
                    Command::Write(id, frame) => {
                        if lanes
                            .get(&id)
                            .is_some_and(|lane| lane.ready && !lane.cancellation.is_cancelled())
                        {
                            send_frame(&mut input, &frame)?;
                        }
                    }
                }
            }
            if let Some(url) = ready.as_ref().filter(|_| online) {
                if !announced {
                    announced = true;
                    let _ = events.try_send(SidebarHostEvent::Ready(url.clone()));
                }
                if let Some(id) = &active_lane
                    && let Some(lane) = lanes.get_mut(id)
                    && !lane.cancellation.is_cancelled()
                    && let Some(config) = lane.config.take()
                {
                    let mut output = io::BufWriter::new(&mut input);
                    for log in std::mem::take(&mut lane.history) {
                        if lane.cancellation.is_cancelled() {
                            break;
                        }
                        super::compatibility_host::send_history(
                            &mut output,
                            "dshr:compat-attach",
                            id,
                            &log,
                        )?;
                    }
                    output.flush()?;
                    drop(output);
                    if lane.cancellation.is_cancelled() {
                        continue;
                    }
                    send_frame(
                        &mut input,
                        &json!({"type":"dshr:compat-attach", "id":id, "config":config}),
                    )?;
                }
                let selected = active_lane.as_ref()
                    .and_then(|id| lanes.get(id))
                    .filter(|lane| lane.ready && !lane.cancellation.is_cancelled())
                    .map(|lane| &lane.session);
                if !pending.as_ref().is_some_and(|(_, selection)| selected == Some(&selection.id)) {
                    continue;
                }
                if let Some((id, session)) = pending.take() {
                    send_frame(
                        &mut input,
                        &json!({
                            "type": "dshr:sidebar-activate", "id": id, "sessionId": session.id,
                            "workspace": session.workspace,
                            "attachBlankWorkspace": session.attach_blank_workspace,
                        }),
                    )?;
                }
            }
        }
        Ok(())
    })();
    drop(input);
    stop_child(&mut child);
    let _ = reader.join();
    result
}

fn send_frame(input: &mut impl Write, frame: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *input, frame)?;
    input.write_all(b"\n")
}
