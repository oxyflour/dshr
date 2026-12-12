use std::path::{Path, PathBuf};

use dshr_plugin_host::OriginalWorkspaceRecorder;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::{Session, ToolCall};

const EVENT: &str = "workspace/changes";

#[derive(Clone)]
pub struct DesktopWorkspaceChanges {
    pub executable: PathBuf,
    pub home: PathBuf,
    pub archive_root: PathBuf,
    pub config: Value,
}

pub(crate) struct WorkspaceCapture<'a> {
    runtime: &'a Runtime,
    settings: &'a DesktopWorkspaceChanges,
    worker: Option<OriginalWorkspaceRecorder>,
    pending: bool,
    turn: u64,
}

impl<'a> WorkspaceCapture<'a> {
    pub(crate) fn start(
        runtime: &'a Runtime,
        settings: &'a DesktopWorkspaceChanges,
        session: &Session,
        turn: u64,
    ) -> Option<Self> {
        if session.header()["origin"] == "subagent"
            || session.header()["delegationDepth"].as_u64().unwrap_or(0) > 0
        {
            return None;
        }
        Some(Self {
            runtime,
            settings,
            worker: None,
            pending: true,
            turn,
        })
    }

    // The original recorder takes its Git baseline at tools/pre-execute.
    // Even a shell or run_code call may write files, so start before the
    // first dispatch, regardless of tool name. A text-only turn needs no Git.
    pub(crate) fn before_dispatch(&mut self, session: &Session) {
        if !std::mem::take(&mut self.pending) {
            return;
        }
        self.worker = self
            .runtime
            .block_on(OriginalWorkspaceRecorder::start(
                crate::plugin_runtime(),
                &self.settings.executable,
                &self.settings.home,
                json!({"workspace":session.workspace(),"session":session.id(),
                "turn":self.turn,"config":self.settings.config}),
            ))
            .map_err(|error| eprintln!("dshr: workspace recorder could not start: {error}"))
            .ok();
    }

    pub(crate) fn capture(&self, session: &Session, call: &ToolCall) {
        if !matches!(call.name.as_str(), "write" | "edit") {
            return;
        }
        let Some(path) = serde_json::from_str::<Value>(&call.arguments)
            .ok()
            .and_then(|value| value["file_path"].as_str().map(str::to_owned))
        else {
            return;
        };
        let Ok(path) = crate::fs_search::workspace_capture_path(session, Path::new(&path)) else {
            return;
        };
        self.capture_path(&path);
    }

    pub(crate) fn capture_from_program(&self, path: &Path) {
        // PTC's synchronous callback is already inside the tool runtime.
        tokio::task::block_in_place(|| self.capture_path(path));
    }

    fn capture_path(&self, path: &Path) {
        if let Some(worker) = &self.worker
            && let Err(error) = self.runtime.block_on(worker.capture(path))
        {
            eprintln!("dshr: workspace file capture failed: {error}");
        }
    }

    pub(crate) fn finish(mut self, session: &Session) -> Option<Value> {
        let last_result =
            session.open_turn_events()?.iter().rev().find(|event| {
                event["type"] == "tool/result" && event["data"]["turn"] == self.turn
            })?["seq"]
                .as_u64()?;
        let archive = crate::new_id().ok()?;
        let worker = self.worker.take()?;
        let recorded = self
            .runtime
            .block_on(worker.finish(&self.settings.archive_root, &archive, last_result))
            .map_err(|error| eprintln!("dshr: workspace review could not be recorded: {error}"))
            .ok()?;
        recorded.then(|| json!({"type":EVENT,"data":{"turn":self.turn,"dshrArchive":archive}}))
    }
}

impl Drop for WorkspaceCapture<'_> {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.runtime.block_on(worker.close());
        }
    }
}
