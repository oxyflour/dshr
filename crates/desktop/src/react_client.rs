use async_channel::{Receiver, Sender};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io;

#[path = "react_embedded.rs"]
mod embedded;

pub(in crate::conversation) fn open_syntax()
-> io::Result<(Sender<Value>, Receiver<io::Result<Value>>)> {
    embedded::open("syntax")
}

pub(in crate::conversation) fn prewarm_ui_runtime() {
    embedded::prewarm_ui_runtime();
}

// D-07.2: every built-in Client uses the same Rust-owned runtime.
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
        embedded::open(match self {
            Self::Approval => "approval",
            Self::Composer => "composer",
            Self::Input => "input",
            Self::Questions => "questions",
            Self::Tools => "tools",
            Self::Trajectory => "trajectory",
            Self::Workspace => "workspace",
        })
    }
}
