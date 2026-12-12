use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

use crate::executor::Executor;

const SOURCE: &str = concat!(
    include_str!("projections.mjs"),
    "\n",
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("persistence.mjs")
);

/// Runs the original DSH persistence package on a dedicated Node connection.
/// The synchronous Core can also call it from inside a different async runtime.
pub struct UpstreamPersistence {
    worker: Mutex<Option<Worker>>,
}

struct Worker {
    requests: Sender<Request>,
    thread: JoinHandle<()>,
}

struct Request {
    operation: &'static str,
    args: Value,
    reply: SyncSender<io::Result<Value>>,
}

impl UpstreamPersistence {
    pub fn open(installation: &Path, root: &Path, compression: &'static str) -> io::Result<Self> {
        let installation = std::path::absolute(installation)?;
        let root = std::path::absolute(root)?;
        let (requests, receiver) = mpsc::channel::<Request>();
        let (ready, starting) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("dsh-persistence".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let (runtime, executor) = match runtime.and_then(|runtime| {
                    let executor = runtime.block_on(start(installation, root, compression))?;
                    Ok((runtime, executor))
                }) {
                    Ok(worker) => worker,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                if ready.send(Ok(())).is_ok() {
                    for request in receiver {
                        let result = runtime.block_on(executor.request_paged(
                            request.operation,
                            request.args,
                            None,
                        ));
                        let _ = request.reply.send(result);
                    }
                }
                runtime.block_on(executor.stop());
            })?;
        match starting.recv() {
            Ok(Ok(())) => Ok(Self {
                worker: Mutex::new(Some(Worker { requests, thread })),
            }),
            result => {
                let _ = thread.join();
                result.map_err(|_| unavailable())??;
                Err(unavailable())
            }
        }
    }

    pub fn request(&self, operation: &'static str, args: Value) -> io::Result<Value> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.worker
            .lock()
            .map_err(|_| unavailable())?
            .as_ref()
            .ok_or_else(unavailable)?
            .requests
            .send(Request {
                operation,
                args,
                reply,
            })
            .map_err(|_| unavailable())?;
        receiver.recv().map_err(|_| unavailable())?
    }

    pub fn shutdown(&self) {
        if let Some(Worker { requests, thread }) = self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            drop(requests);
            let _ = thread.join();
        }
    }
}

impl Drop for UpstreamPersistence {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn start(installation: PathBuf, root: PathBuf, compression: &str) -> io::Result<Executor> {
    let executor = Executor::open_source(SOURCE, &installation, Duration::from_secs(20)).await?;
    executor
        .request_paged(
            "mount",
            json!({"root": root, "compression": compression}),
            None,
        )
        .await?;
    Ok(executor)
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "DSH persistence worker is closed",
    )
}
