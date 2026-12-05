use std::io;
use std::path::{Path, PathBuf};

use dshr_plugin_host::UpstreamSessionQuery;
use dshr_session_log::{Encoding, SessionPersistence, SessionSnapshot};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{PersistenceConfig, PersistenceSelection, invalid};

mod native;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum QueryBackend {
    #[default]
    Auto,
    Rust,
    Dsh,
}

/// Session queries scoped to one persistence root. The original executor is shared
/// by requests that need it, so SQLite indexes and cursors keep their lifetime.
pub struct SessionQuery {
    root: PathBuf,
    store: SessionPersistence,
    config: Value,
    installation: Option<QueryInstallation>,
    original_persistence: bool,
    native: bool,
    backend: QueryBackend,
    original: Option<OriginalQuery>,
}

enum QueryInstallation {
    Unpacked(PathBuf),
    Desktop(PathBuf),
}

struct OriginalQuery {
    runtime: tokio::runtime::Runtime,
    query: UpstreamSessionQuery,
}

impl SessionQuery {
    pub fn open(
        persistence: PersistenceConfig,
        installation: &Path,
        config: Value,
    ) -> io::Result<Self> {
        Self::with_backend(persistence, Some(installation), config, QueryBackend::Dsh)
    }

    pub fn with_backend(
        persistence: PersistenceConfig,
        installation: Option<&Path>,
        config: Value,
        backend: QueryBackend,
    ) -> io::Result<Self> {
        Self::with_installation(
            persistence,
            installation.map(|path| QueryInstallation::Unpacked(path.to_owned())),
            config,
            backend,
        )
    }

    /// Use the SQLite plugin in the installed Desktop bundle with Rust persistence.
    pub fn open_desktop(root: PathBuf, executable: &Path, config: Value) -> io::Result<Self> {
        Self::with_installation(
            PersistenceConfig {
                root,
                engine: PersistenceSelection::Rust,
                default_encoding: Encoding::Zstandard,
            },
            Some(QueryInstallation::Desktop(executable.to_owned())),
            config,
            QueryBackend::Dsh,
        )
    }

    fn with_installation(
        persistence: PersistenceConfig,
        installation: Option<QueryInstallation>,
        config: Value,
        backend: QueryBackend,
    ) -> io::Result<Self> {
        let original_persistence = matches!(persistence.engine, PersistenceSelection::Dsh { .. });
        let native = backend != QueryBackend::Dsh
            && !original_persistence
            && config == json!({"path": ":memory:", "openAt": "never"});
        if backend == QueryBackend::Rust && !native {
            return Err(invalid(
                "--query-backend rust requires standard openAt: never and Rust persistence",
            ));
        }
        let installation = match persistence.engine {
            PersistenceSelection::Rust => installation,
            PersistenceSelection::Dsh { installation } => {
                Some(QueryInstallation::Unpacked(installation))
            }
        };
        let root = std::path::absolute(&persistence.root)?;
        let mut session = Self {
            store: SessionPersistence::new(&root, persistence.default_encoding)?,
            root,
            config,
            installation,
            original_persistence,
            native,
            backend,
            original: None,
        };
        // An explicitly configured startup index must open before reading requests.
        if !native {
            session.connect()?;
        }
        Ok(session)
    }

    fn connect(&mut self) -> io::Result<()> {
        if self.original.is_some() {
            return Ok(());
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let installation = self.installation.as_ref().ok_or_else(|| {
            invalid("original session queries require --dsh-install or profile dshInstall")
        })?;
        let original_root = if self.original_persistence {
            let compression = match self.store.root_encoding()? {
                Encoding::Jsonl => "none",
                Encoding::Zstandard => "zstd",
            };
            Some((self.root.as_path(), compression))
        } else {
            None
        };
        let query = crate::measure_phase!(
            query_original_open,
            runtime.block_on(async {
                match installation {
                    QueryInstallation::Unpacked(path) => {
                        UpstreamSessionQuery::open(path, self.config.clone(), original_root).await
                    }
                    QueryInstallation::Desktop(executable) => {
                        UpstreamSessionQuery::open_desktop(executable, self.config.clone()).await
                    }
                }
            })
        )?;
        self.original = Some(OriginalQuery { runtime, query });
        Ok(())
    }

    pub fn execute(&mut self, request: Value) -> io::Result<Value> {
        self.execute_with(request, None, |_, _| {
            Err(invalid("unexpected session query catalog callback"))
        })
    }

    pub(crate) fn execute_with(
        &mut self,
        request: Value,
        cancellation: Option<&crate::Cancellation>,
        mut additional: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        if self.native
            && let Some(response) =
                crate::measure_phase!(query_native, native::execute(&self.store, &request))
        {
            return Ok(response);
        }
        if self.backend == QueryBackend::Rust || self.installation.is_none() {
            return Ok(json!({"ok":false, "error":{"name":"QueryRequestError",
                "code":"SESSION_QUERY_ORIGINAL_REQUIRED",
                "message":"this session query requires the original DSH backend"}}));
        }
        self.connect()?;
        let mut page = None;
        let original = self.original.as_mut().expect("connected query executor");
        crate::measure_phase!(
            query_original,
            original.runtime.block_on(async {
                let query = original.query.query(request, |operation, args| {
                    if self.original_persistence {
                        return Err(invalid("original query requested native data"));
                    }
                    match operation {
                        "catalog/read" if page.is_none() => {
                            let encoded = crate::measure_phase!(
                                query_catalog_read,
                                read_source(&self.store, &args)
                            )
                            .or_else(|error| {
                                let name = match error.kind() {
                                    io::ErrorKind::NotFound => "SessionPersistenceNotFoundError",
                                    io::ErrorKind::InvalidData => {
                                        "SessionPersistenceCorruptionError"
                                    }
                                    io::ErrorKind::Unsupported => "SessionFormatUnsupportedError",
                                    _ => "Error",
                                };
                                serde_json::to_string(
                                    &json!({"error": {"name": name, "message": error.to_string()}}),
                                )
                                .map_err(io::Error::from)
                            })?;
                            page = Some((encoded, 0));
                        }
                        "catalog/next" if page.is_some() => (),
                        "catalog/read" | "catalog/next" => {
                            return Err(invalid("unexpected session query catalog callback"));
                        }
                        _ => return additional(operation, args),
                    }
                    let (encoded, offset) = page.as_mut().expect("active catalog response");
                    let end =
                        encoded.floor_char_boundary((*offset + 256 * 1024).min(encoded.len()));
                    let more = end < encoded.len();
                    let reply = json!({"part": &encoded[*offset..end], "more": more});
                    *offset = end;
                    if !more {
                        page = None;
                    }
                    Ok(reply)
                });
                if let Some(cancellation) = cancellation {
                    tokio::select! {
                        biased;
                        () = cancellation.cancelled() => {
                            Err(io::Error::new(io::ErrorKind::Interrupted, "turn cancelled"))
                        }
                        result = query => result,
                    }
                } else {
                    query.await
                }
            })
        )
    }

    pub fn close(self) {
        if let Some(original) = self.original {
            original.runtime.block_on(original.query.close());
        }
    }
}

#[derive(Serialize)]
struct CatalogResponse<T> {
    value: T,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredSession<'a> {
    header: Value,
    events: &'a [Value],
    inherited_event_count: usize,
}

fn read_source(store: &SessionPersistence, request: &Value) -> io::Result<String> {
    let id = || {
        request["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("session query requires a nonempty session id"))
    };
    let encoded = match request["operation"].as_str() {
        Some("list") => {
            let value: Vec<_> = store
                .list()?
                .into_iter()
                .map(SessionSnapshot::into_json)
                .collect();
            serde_json::to_string(&CatalogResponse { value })?
        }
        Some("stat") => {
            let value = store.stat(id()?)?.map(SessionSnapshot::into_json);
            serde_json::to_string(&CatalogResponse { value })?
        }
        Some("read") => {
            let log = store.read(id()?, None)?;
            let mut header = log.header().clone();
            header
                .as_object_mut()
                .expect("validated stored header")
                .remove("type");
            let value = StoredSession {
                header,
                events: log.events(),
                inherited_event_count: log.inherited_event_count()?,
            };
            serde_json::to_string(&CatalogResponse { value })?
        }
        _ => return Err(invalid("unsupported read-only session catalog operation")),
    };
    Ok(encoded)
}
