use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::mpsc,
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use dshr_agent_core::Cancellation;
use serde::Deserialize;
use serde_json::json;
use tempfile::TempDir;
use url::Url;

use crate::{
    compatibility_host::{desktop_installation, desktop_node, stop_child},
    ui_preferences::UiPreferences,
    web_compat::host_url,
};

pub(crate) struct SidebarSelection {
    pub(crate) id: String,
    pub(crate) workspace: PathBuf,
    pub(crate) directory: PathBuf,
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
    Fatal {
        message: String,
    },
    #[serde(other)]
    Other,
}

pub(crate) struct SidebarHost {
    requests: mpsc::Sender<(String, SidebarSelection)>,
    shutdown: Cancellation,
    pub(crate) finished: Receiver<()>,
}

impl SidebarHost {
    pub(crate) fn start(
        data_home: &Path,
    ) -> io::Result<(Self, Receiver<SidebarHostEvent>, PathBuf)> {
        let scratch = data_home.join("compat-runtime");
        fs::create_dir_all(&scratch)?;
        let files = tempfile::Builder::new()
            .prefix("cef-sidebar-")
            .tempdir_in(scratch)?;
        let browser_data = files.path().join("cef");
        let data_home = data_home.to_owned();
        let (requests, pending) = mpsc::channel();
        let (send, events) = async_channel::unbounded();
        let (complete, finished) = async_channel::bounded(1);
        let shutdown = Cancellation::default();
        let stop = shutdown.clone();
        thread::Builder::new()
            .name("dshr-sidebar-host".into())
            .spawn(move || {
                if let Err(error) = run(&files, &data_home, pending, &send, &stop)
                    && !stop.is_cancelled()
                {
                    let _ = send.try_send(SidebarHostEvent::Failed(error.to_string()));
                }
                drop(complete);
            })?;
        Ok((
            Self {
                requests,
                shutdown,
                finished,
            },
            events,
            browser_data,
        ))
    }

    pub(crate) fn select(&self, id: String, session: SidebarSelection) -> io::Result<()> {
        self.requests
            .send((id, session))
            .map_err(|_| io::Error::other("官方侧栏 Host 已退出"))
    }

    pub(crate) fn stop(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for SidebarHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn prepare(home: &Path) -> io::Result<()> {
    let bridge = home.join("bridge");
    fs::create_dir_all(&bridge)?;
    fs::create_dir_all(home.join("sessions"))?;
    let module = Url::from_file_path(bridge.join("host.mjs"))
        .map_err(|()| io::Error::other("无法定位侧栏 Host 模块"))?;
    let quote = |string: &str| serde_json::to_string(string).map_err(io::Error::from);
    let patch = format!(
        "- id: session-persistence-jsonl\n  disabled: false\n  config:\n    root: {}\n    compression: none\n\
         - id: desktop-product-telemetry\n  disabled: true\n- insert:\n    - id: dshr-sidebar\n      name: {}\n",
        quote(&home.join("sessions").to_string_lossy())?,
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
    requests: mpsc::Receiver<(String, SidebarSelection)>,
    events: &Sender<SidebarHostEvent>,
    shutdown: &Cancellation,
) -> io::Result<()> {
    let home = files.path().join("dsh");
    prepare(&home)?;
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
                    if send.send(serde_json::from_str::<Frame>(&line)).is_err() {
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
        while !shutdown.is_cancelled() {
            match frames.recv_timeout(Duration::from_millis(30)) {
                Ok(frame) => match frame? {
                    Frame::Ready { url } => {
                        ready = Some(
                            host_url(&url)
                                .ok_or_else(|| io::Error::other("官方侧栏返回了无效的本地地址"))?,
                        )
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
                    Frame::Fatal { message } => return Err(io::Error::other(message)),
                    Frame::Other => {}
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("官方侧栏 Host 已退出"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for request in requests.try_iter() {
                pending = Some(request);
            }
            if let Some(url) = ready.as_ref().filter(|_| online) {
                if !announced {
                    announced = true;
                    let _ = events.try_send(SidebarHostEvent::Ready(url.clone()));
                }
                if let Some((id, session)) = pending.take() {
                    serde_json::to_writer(
                        &mut input,
                        &json!({
                            "type": "dshr:sidebar-activate", "id": id, "sessionId": session.id,
                            "workspace": session.workspace, "workingDirectory": session.directory,
                        }),
                    )?;
                    input.write_all(b"\n")?;
                    input.flush()?;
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
