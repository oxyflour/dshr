use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use cordis_core::{Context, Plugin, Service};
use dshr_plugin_host::UpstreamPersistence;
use dshr_session_log::{
    Encoding, SessionLog, SessionPersistence, SessionSnapshot, SessionWriteHandle,
};
use serde_json::{Value, json};

use crate::{SessionProjections, invalid};

pub struct PersistenceService(pub PersistenceBackend);

impl Service for PersistenceService {
    const NAME: &'static str = "sessionPersistence";
}

pub struct PersistencePlugin;

pub struct PersistenceConfig {
    pub root: PathBuf,
    pub engine: PersistenceSelection,
    pub default_encoding: Encoding,
}

pub enum PersistenceSelection {
    Rust,
    Dsh { installation: PathBuf },
}

#[derive(Clone)]
pub enum PersistenceBackend {
    Rust(SessionPersistence),
    Dsh(Arc<UpstreamPersistence>),
}

impl Plugin for PersistencePlugin {
    type Config = PersistenceConfig;
    type Input = PersistenceConfig;
    type PrepareError = io::Error;
    type ApplyError = io::Error;

    fn prepare(&self, mut config: PersistenceConfig) -> io::Result<PersistenceConfig> {
        config.root = std::path::absolute(config.root)?;
        if let PersistenceSelection::Dsh { installation } = &mut config.engine {
            *installation = std::path::absolute(&*installation)?;
        }
        Ok(config)
    }

    async fn apply(&self, ctx: Context, config: &PersistenceConfig) -> io::Result<()> {
        let native = SessionPersistence::new(&config.root, config.default_encoding)?;
        let store = match &config.engine {
            PersistenceSelection::Rust => PersistenceBackend::Rust(native),
            PersistenceSelection::Dsh { installation } => {
                let installation = installation.clone();
                let root = config.root.clone();
                let worker = tokio::task::spawn_blocking(move || {
                    let compression = match native.root_encoding()? {
                        Encoding::Jsonl => "none",
                        Encoding::Zstandard => "zstd",
                    };
                    UpstreamPersistence::open(&installation, &root, compression)
                })
                .await
                .map_err(io::Error::other)??;
                PersistenceBackend::Dsh(Arc::new(worker))
            }
        };
        let teardown = store.clone();
        let _cleanup = ctx
            .effect(move || async move {
                match teardown {
                    PersistenceBackend::Rust(store) => store.shutdown(),
                    PersistenceBackend::Dsh(worker) => {
                        let _ = tokio::task::spawn_blocking(move || worker.shutdown()).await;
                    }
                }
            })
            .map_err(io::Error::other)?;
        let _publication = ctx
            .provide(Arc::new(PersistenceService(store.clone())))
            .map_err(io::Error::other)?;
        Ok(())
    }
}

impl PersistenceBackend {
    pub fn read(&self, id: &str, expected: Option<&Value>) -> io::Result<Arc<SessionLog>> {
        match self {
            Self::Rust(store) => store.read(id, expected),
            Self::Dsh(worker) => {
                let reply = worker.request("read", json!({"id": id, "expected": expected}))?;
                decode_snapshot(reply, id, expected).map(Arc::new)
            }
        }
    }

    pub(crate) fn read_projections(&self, id: &str, expected: Option<&Value>) -> io::Result<Value> {
        match self {
            Self::Rust(store) => {
                let log = store.read(id, expected)?;
                SessionProjections::restore(log.events()).snapshot(log.header(), log.events())
            }
            Self::Dsh(worker) => {
                worker.request("projections", json!({"id": id, "expected": expected}))
            }
        }
    }

    pub(crate) fn open_write(
        &self,
        id: &str,
        expected: Option<&Value>,
        new_header: Option<&Value>,
    ) -> io::Result<(PersistenceWriter, SessionLog)> {
        match self {
            Self::Rust(store) => {
                let (writer, log) = if let Some(new_header) = new_header {
                    store.open_or_create(new_header, expected.is_some())?
                } else {
                    store.open_write(id, expected)?
                };
                Ok((PersistenceWriter::Rust(writer), log))
            }
            Self::Dsh(worker) => {
                let request = json!({"id": id, "expected": expected, "create": new_header});
                let reply = worker.request("open-write", request)?;
                let writer = DshWriter {
                    worker: worker.clone(),
                    id: id.to_owned(),
                };
                let log = decode_snapshot(reply, id, expected)?;
                Ok((PersistenceWriter::Dsh(writer), log))
            }
        }
    }

    pub(crate) fn create_seeded(
        &self,
        log: &SessionLog,
        cut: usize,
    ) -> io::Result<PersistenceWriter> {
        match self {
            Self::Rust(store) => {
                let mut writer = store.create(log.header(), Some(cut as u64))?;
                writer.append(log.events())?;
                Ok(PersistenceWriter::Rust(writer))
            }
            Self::Dsh(worker) => {
                let id = log.header()["id"]
                    .as_str()
                    .expect("validated session header");
                worker.request(
                    "create-seeded",
                    json!({
                        "header": log.header(), "cut": cut, "events": log.events(),
                    }),
                )?;
                Ok(PersistenceWriter::Dsh(DshWriter {
                    worker: worker.clone(),
                    id: id.to_owned(),
                }))
            }
        }
    }

    pub fn stat(&self, id: &str) -> io::Result<Value> {
        match self {
            Self::Rust(store) => store
                .stat(id)
                .map(|entry| entry.map_or(Value::Null, SessionSnapshot::into_json)),
            Self::Dsh(worker) => worker.request("stat", json!({"id": id})),
        }
    }

    pub fn list(&self) -> io::Result<Value> {
        match self {
            Self::Rust(store) => Ok(Value::Array(
                store
                    .list()?
                    .into_iter()
                    .map(SessionSnapshot::into_json)
                    .collect(),
            )),
            Self::Dsh(worker) => worker.request("list", Value::Null),
        }
    }
}

pub(crate) enum PersistenceWriter {
    Rust(SessionWriteHandle),
    Dsh(DshWriter),
}

impl PersistenceWriter {
    pub(crate) fn append(&mut self, events: &[Value]) -> io::Result<()> {
        match self {
            Self::Rust(writer) => writer.append(events),
            Self::Dsh(writer) => writer
                .worker
                .request("append", json!({"id": writer.id, "events": events}))
                .map(|_| ()),
        }
    }

    pub(crate) fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Rust(writer) => writer.flush(),
            Self::Dsh(writer) => writer
                .worker
                .request("flush", json!({"id": writer.id}))
                .map(|_| ()),
        }
    }
}

pub(crate) struct DshWriter {
    worker: Arc<UpstreamPersistence>,
    id: String,
}

impl Drop for DshWriter {
    fn drop(&mut self) {
        if self
            .worker
            .request("close", json!({"id": self.id}))
            .is_err()
        {
            self.worker.shutdown();
        }
    }
}

fn decode_snapshot(mut reply: Value, id: &str, expected: Option<&Value>) -> io::Result<SessionLog> {
    let header = reply["header"].take();
    if header["id"] != id || expected.is_some_and(|value| header["cwd"] != value["cwd"]) {
        return Err(invalid(
            "session id or workspace does not match the stored header",
        ));
    }
    let Value::Array(events) = reply["events"].take() else {
        return Err(invalid("DSH persistence snapshot has no event array"));
    };
    SessionLog::from_snapshot(header, events)
}
