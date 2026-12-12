use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::{Cancellation, ToolCall, ToolDefinition, ToolReply};

pub(crate) const NAME: &str = "load_workspace_dependencies";
const SCHEMA: &str = include_str!("workspace-dependency-schema.json");

#[derive(Clone)]
pub struct DesktopWorkspaceDependencies {
    pub executable: PathBuf,
    pub home: PathBuf,
}

impl DesktopWorkspaceDependencies {
    fn source(&self) -> PathBuf {
        self.executable
            .with_file_name("resources")
            .join("runtime/primary-runtime")
    }

    fn root(&self) -> PathBuf {
        self.home.join("dsh-runtimes/dsh-primary-runtime")
    }

    pub(crate) fn config(&self) -> Value {
        json!({ "source": self.source(), "root": self.root() })
    }

    fn acquire(&self, cancellation: &Cancellation) -> io::Result<File> {
        let parent = self.home.join("dsh-runtimes");
        fs::create_dir_all(&parent)?;
        if !parent
            .canonicalize()?
            .starts_with(self.home.canonicalize()?)
        {
            return Err(io::Error::other(
                "workspace dependency installation is outside the DSHR home",
            ));
        }
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join(".dshr-primary-runtime.lock"))?;
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            cancellation.check()?;
            match lease.try_lock() {
                Ok(()) => return Ok(lease),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(35));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "workspace dependency installation is busy",
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}

pub(crate) struct WorkspaceDependencies<'a> {
    runtime: &'a Runtime,
    settings: DesktopWorkspaceDependencies,
    schema: Value,
}

impl<'a> WorkspaceDependencies<'a> {
    pub(crate) fn new(
        runtime: &'a Runtime,
        settings: &DesktopWorkspaceDependencies,
    ) -> io::Result<Self> {
        Ok(Self {
            runtime,
            settings: settings.clone(),
            schema: serde_json::from_str(SCHEMA)?,
        })
    }

    pub(crate) fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: NAME.into(),
            description: self.schema["description"]
                .as_str()
                .expect("locked dependency description")
                .into(),
            input_schema: self.schema["parameters"].clone(),
        }
    }

    pub(crate) fn execute(&self, call: &ToolCall, cancel: &Cancellation) -> io::Result<ToolReply> {
        crate::plugins_cli::decode_tool_reply(self.result(call, cancel)?, NAME)
    }

    pub(crate) fn execute_program(
        &self,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        tokio::task::block_in_place(|| self.result(call, cancel))
    }

    fn result(&self, call: &ToolCall, cancel: &Cancellation) -> io::Result<Value> {
        cancel.check()?;
        // The official installer serializes calls in one instance. This lease also
        // covers concurrent Rust turns and keeps the staged replacement atomic.
        let _lease = self.settings.acquire(cancel)?;
        let result = self
            .runtime
            .block_on(dshr_plugin_host::execute_workspace_dependency_tool(
                crate::plugin_runtime(),
                &self.settings.executable,
                &self.settings.home,
                &self.settings.source(),
                &self.settings.root(),
                &self.schema,
                &call.id,
                &call.arguments,
            ));
        cancel.check()?;
        result
    }
}
