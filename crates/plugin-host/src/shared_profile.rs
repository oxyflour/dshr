use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::shared_transport::{Callback, SharedTransport};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

const SOURCE: &str = concat!(
    include_str!("profile-runtime.mjs"),
    "\n",
    include_str!("profile-boot.mjs"),
    "\n",
    include_str!("shared-driver.mjs"),
    "\n",
    include_str!("session-routes.mjs"),
    "\n",
    include_str!("shared-profile.mjs"),
    "\n",
    include_str!("shared-transport.mjs")
);

/// Profile-owned Cordis context for the Rust Headless driver's extension points.
pub struct SharedProfile(SharedTransport);

impl SharedProfile {
    pub async fn open(
        installation: &Path,
        home: Option<&Path>,
        request: Value,
    ) -> io::Result<(Self, Value)> {
        let executor = SharedTransport::open(SOURCE, installation, home)?;
        let start = async {
            let hello = executor
                .request("hello", Value::Null, DEFAULT_TIMEOUT, None)
                .await?;
            if !crate::profile::supported_pair(&hello) {
                return Err(io::Error::other(
                    "shared Cordis disagrees with the pinned DSH release",
                ));
            }
            executor
                .request("profile/start", request, DEFAULT_TIMEOUT, None)
                .await
        }
        .await;
        match start {
            Ok(definitions) => Ok((Self(executor), definitions)),
            Err(error) => {
                executor.close().await;
                Err(error)
            }
        }
    }

    pub async fn pre_step(&self, request: Value) -> io::Result<Value> {
        self.0
            .request("agent/pre-step", request, DEFAULT_TIMEOUT, None)
            .await
    }

    pub async fn sync(&self, request: Value) -> io::Result<Value> {
        self.0
            .request("session/sync", request, DEFAULT_TIMEOUT, None)
            .await
    }

    pub async fn close_session(&self, request: Value) -> io::Result<Value> {
        self.0
            .request("session/close", request, DEFAULT_TIMEOUT, None)
            .await
    }

    pub async fn plan(&self, request: Value) -> io::Result<Value> {
        self.0
            .request("tools/plan", request, DEFAULT_TIMEOUT, None)
            .await
    }

    pub async fn execute(
        &self,
        request: Value,
        deadline: Option<Duration>,
        callback: &mut Callback<'_>,
    ) -> io::Result<Value> {
        self.0
            .request(
                "tool/execute",
                request,
                deadline.unwrap_or(DEFAULT_TIMEOUT),
                Some(callback),
            )
            .await
    }

    pub async fn stream(&self, request: Value, callback: &mut Callback<'_>) -> io::Result<Value> {
        self.0
            .request(
                "model/stream",
                request,
                Duration::from_secs(900),
                Some(callback),
            )
            .await
    }

    pub async fn drive(&self, request: Value, callback: &mut Callback<'_>) -> io::Result<Value> {
        self.0
            .request(
                "agent/drive",
                request,
                Duration::from_secs(900),
                Some(callback),
            )
            .await
    }

    pub async fn close(&mut self) {
        self.0.close().await;
    }
}
