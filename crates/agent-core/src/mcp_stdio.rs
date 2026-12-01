use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use dshr_plugin_host::tool_worker_environment;
use futures_util::{SinkExt, StreamExt};
use rmcp::service::{RoleClient, RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use rmcp::transport::streamable_http_client::StreamableHttpResponseLimits;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::mcp_catalog::CatalogTasks;

pub(crate) struct StdioConfig {
    pub(crate) command: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) cwd: Option<PathBuf>,
}

impl StdioConfig {
    pub(crate) fn validate(&self) -> io::Result<()> {
        if !self.command.is_absolute()
            || self
                .command
                .extension()
                .and_then(|value| value.to_str())
                .is_none_or(|extension| !extension.eq_ignore_ascii_case("exe"))
            || self.cwd.as_ref().is_some_and(|cwd| !cwd.is_absolute())
        {
            return Err(invalid(
                "native MCP stdio requires an absolute .exe path and an absolute working directory if given",
            ));
        }
        let mut names = HashSet::new();
        if self.args.iter().any(|arg| arg.contains('\0'))
            || self.env.iter().any(|(key, value)| {
                key.is_empty()
                    || key.contains(['=', '\0'])
                    || value.contains('\0')
                    || !names.insert(key.to_ascii_uppercase())
            })
        {
            return Err(invalid("invalid native MCP stdio arguments or environment"));
        }
        Ok(())
    }

    pub(crate) fn spawn(&self, tasks: CatalogTasks) -> io::Result<(StdioTransport, Child)> {
        let mut command = Command::new(&self.command);
        command
            .args(&self.args)
            .env_clear()
            .envs(tool_worker_environment())
            .envs(&self.env)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        let mut child = dshr_plugin_host::with_process_spawn(|| command.spawn())?;
        let input = child.stdin.take().expect("spawned MCP pipe");
        let output = child.stdout.take().expect("spawned MCP pipe");
        let max_message_size = StreamableHttpResponseLimits::default().max_sse_event_size;
        Ok((
            StdioTransport {
                input: Arc::new(Mutex::new(Some(FramedWrite::new(input, LinesCodec::new())))),
                output: FramedRead::new(output, LinesCodec::new_with_max_length(max_message_size)),
                tasks,
            },
            child,
        ))
    }
}

pub(crate) struct StdioTransport {
    input: Arc<Mutex<Option<FramedWrite<ChildStdin, LinesCodec>>>>,
    output: FramedRead<ChildStdout, LinesCodec>,
    tasks: CatalogTasks,
}

impl Transport<RoleClient> for StdioTransport {
    type Error = io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let input = self.input.clone();
        self.tasks.track_request(&item);
        async move {
            let mut input = input.lock().await;
            let input = input
                .as_mut()
                .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
            input
                .send(serde_json::to_string(&item)?)
                .await
                .map_err(io::Error::other)
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        while let Some(Ok(line)) = self.output.next().await {
            if let Ok(message) = self.tasks.decode_stdio(&line) {
                return Some(message);
            }
        }
        None
    }

    async fn close(&mut self) -> io::Result<()> {
        self.input.lock().await.take();
        Ok(())
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
