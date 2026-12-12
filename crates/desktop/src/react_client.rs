use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    process::Stdio,
    thread,
};

use async_channel::{Receiver, Sender};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::compatibility_host::{desktop_installation, desktop_node};

#[path = "react_embedded.rs"]
mod embedded;

const WORKER: &str = include_str!("../compat/react-approval.bundle.cjs");

// D-07.2: each call opens an independent UI instance. Keep rendering code
// unaware of the transport while M1-RT-02 replaces the legacy adapter.
pub(in crate::conversation) enum ReactClient {
    Approval,
    Composer,
    Input,
    Questions,
    Tools,
    Trajectory,
    Workspace,
}

impl ReactClient {
    pub(in crate::conversation) fn open<T: DeserializeOwned + Send + 'static>(
        self,
    ) -> io::Result<(Sender<Value>, Receiver<io::Result<T>>)> {
        let mode = match self {
            Self::Approval => return embedded::open("approval"),
            Self::Composer => return embedded::open("composer"),
            Self::Input => return embedded::open("input"),
            Self::Questions => return embedded::open("questions"),
            Self::Tools => "tools",
            Self::Trajectory => "trajectory",
            Self::Workspace => "workspace",
        };
        open_legacy_process(mode)
    }
}

fn open_legacy_process<T: DeserializeOwned + Send + 'static>(
    mode: &str,
) -> io::Result<(Sender<Value>, Receiver<io::Result<T>>)> {
    let executable = desktop_installation()?;
    let archive = executable
        .parent()
        .ok_or_else(|| io::Error::other("无效的 DSH 安装目录"))?
        .join("resources/app.asar");
    let directory = tempfile::Builder::new()
        .prefix("dshr-react-client-")
        .tempdir()?;
    let script = directory.path().join("client.cjs");
    fs::write(&script, WORKER)?;
    let mut child = desktop_node(executable)
        .arg(script)
        .arg(archive)
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let (commands, input) = async_channel::unbounded::<Value>();
    let (output, frames) = async_channel::bounded(32);
    thread::spawn(move || {
        while let Ok(value) = input.recv_blocking() {
            if serde_json::to_writer(&mut stdin, &value).is_err() || stdin.write_all(b"\n").is_err()
            {
                break;
            }
        }
    });
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let frame = line.and_then(|line| {
                if line.len() > 1024 * 1024 {
                    return Err(io::Error::other("React Client 响应过大"));
                }
                serde_json::from_str(&line).map_err(io::Error::other)
            });
            let malformed = frame.is_err();
            if output.send_blocking(frame).is_err() || malformed {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        drop(directory);
    });
    Ok((commands, frames))
}
