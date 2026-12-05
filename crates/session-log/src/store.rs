use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf, absolute};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Value, json};

use crate::generation::Generation;
use crate::layout::check_identity;
use crate::migration::publish::{TailPolicy, prepare};
use crate::query::{
    Catalog, check_path, future_version, list_sessions, physical_revision, stat_session,
};
use crate::resume;
use crate::writer::validate_batch;
use crate::{
    Encoding, MAX_SAFE_INTEGER, SessionLog, SessionSnapshot, SessionWriteLease, Tail,
    V4SessionWriter, VERSION, artifact_path, invalid, measure_read,
};

/// One mounted persistence instance. Handles share its in-process ownership
/// and pending headers. Shutdown closes them and releases every file lease.
#[derive(Clone)]
pub struct SessionPersistence(Arc<Backend>);

struct Backend {
    root: PathBuf,
    default_encoding: Encoding,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    closed: bool,
    counter: u64,
    writers: HashMap<String, Writer>,
    snapshots: VecDeque<CachedLog>,
}

struct CachedLog {
    path: PathBuf,
    revision: (String, u64),
    log: Arc<SessionLog>,
}

const MAX_CACHED_LOGS: usize = 2;

enum Writer {
    Pending(Pending),
    Durable(V4SessionWriter),
}

struct Pending {
    header: Value,
    revision: String,
    lease: Option<SessionWriteLease>,
}

impl Pending {
    fn snapshot(&self) -> SessionSnapshot {
        let mut header = self.header.clone();
        header
            .as_object_mut()
            .expect("validated header")
            .remove("type");
        SessionSnapshot {
            header,
            revision: self.revision.clone(),
            artifact: None,
        }
    }

    fn log(&self) -> SessionLog {
        SessionLog {
            header: self.header.clone(),
            events: Vec::new(),
            tail: Tail::Complete,
        }
    }
}

impl SessionPersistence {
    pub fn new(root: &Path, default_encoding: Encoding) -> io::Result<Self> {
        let root = absolute(root)?;
        Ok(Self(Arc::new(Backend {
            root,
            default_encoding,
            state: Mutex::default(),
        })))
    }

    pub fn independent(&self) -> Self {
        Self(Arc::new(Backend {
            root: self.0.root.clone(),
            default_encoding: self.0.default_encoding,
            state: Mutex::default(),
        }))
    }

    pub fn root_encoding(&self) -> io::Result<Encoding> {
        drop(self.state()?);
        Ok(Catalog::read(&self.0.root)?
            .encoding
            .unwrap_or(self.0.default_encoding))
    }

    /// A new session is visible to this instance before its first append or
    /// explicit flush. A zero inherited count is allowed for a seeded session.
    pub fn create(
        &self,
        header: &Value,
        inherited_event_count: Option<u64>,
    ) -> io::Result<SessionWriteHandle> {
        validate_creation(header, inherited_event_count)?;
        let id = session_id(header)?;
        let mut state = self.state()?;
        if state.writers.contains_key(id) || Catalog::read(&self.0.root)?.find(id)?.is_some() {
            return Err(exists());
        }
        Ok(self.register(&mut state, header, id).0)
    }

    pub fn read(&self, id: &str, expected: Option<&Value>) -> io::Result<Arc<SessionLog>> {
        {
            let state = self.state()?;
            if let Some(Writer::Pending(pending)) = state.writers.get(id) {
                if let Some(expected) = expected {
                    check_identity(&pending.header, expected)?;
                }
                return Ok(Arc::new(pending.log()));
            }
        }
        let read = || self.read_stored(id, expected);
        match read() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => read(),
            result => result,
        }
    }

    pub fn copy_for_headless(&self, id: &str, output: &Path) -> io::Result<Value> {
        drop(self.state()?);
        let source_root = fs::canonicalize(&self.0.root)?;
        let output = absolute(output)?;
        let parent = output
            .parent()
            .ok_or_else(|| invalid("expected an output directory name"))?;
        let parent = fs::canonicalize(parent)?;
        if parent.starts_with(&source_root) {
            return Err(invalid(
                "the Headless output directory must be outside the source data root",
            ));
        }
        let name = output
            .file_name()
            .ok_or_else(|| invalid("expected an output directory name"))?;
        let destination = parent.join(name);
        let catalog = Catalog::read(&self.0.root)?;
        let original = catalog.find(id)?.ok_or_else(missing)?;
        original.require_regular()?;
        if original.version != VERSION {
            return Err(invalid(
                "Headless export requires a stored V4 source session",
            ));
        }
        let log = self.read_current(original, id, None)?;
        let (copy, added) = crate::migration::export_headless(&log)?;
        let artifact = artifact_path(&output, copy.header(), original.encoding)?;
        fs::create_dir(&destination)?;
        V4SessionWriter::create(
            &destination,
            original.encoding,
            copy.header(),
            copy.events(),
        )?;
        Ok(json!({
            "sessionId": id, "dataDir": output, "cwd": copy.header()["cwd"], "path": artifact,
            "systemHeadAdded": added, "events": copy.events().len(),
        }))
    }

    /// Check whether the destination already contains the same complete copy.
    pub fn contains_copy(&self, source: &SessionLog) -> io::Result<bool> {
        let id = session_id(source.header())?;
        match self.read(id, None) {
            Ok(existing)
                if existing.tail() == Tail::Complete
                    && existing.header() == source.header()
                    && existing.events() == source.events() =>
            {
                Ok(true)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("session {id} already contains different history"),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Publish a copied snapshot through the same lease and atomic writer as new sessions.
    pub fn import_copy(&self, source: &SessionLog) -> io::Result<bool> {
        drop(self.state()?);
        if source.tail() != Tail::Complete {
            return Err(invalid("an imported session must have a complete log"));
        }
        if self.contains_copy(source)? {
            return Ok(false);
        }
        let encoding = self.root_encoding()?;
        match V4SessionWriter::create(&self.0.root, encoding, source.header(), source.events()) {
            Ok(writer) => {
                drop(writer);
                Ok(true)
            }
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && self.contains_copy(source)? =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn read_stored(&self, id: &str, expected: Option<&Value>) -> io::Result<Arc<SessionLog>> {
        let root = &self.0.root;
        let catalog = Catalog::read(root)?;
        let selected = catalog.find(id)?.ok_or_else(missing)?;
        selected.require_regular()?;
        match selected.version {
            VERSION => self.read_current(selected, id, expected),
            0..VERSION => {
                let prepared = prepare(root, selected, expected, TailPolicy::PhysicalRecovery)?;
                verify(root, id, selected, prepared.header(), expected)?;
                prepared.restore().map(Arc::new)
            }
            version => Err(future_version(version, &selected.path)),
        }
    }

    fn read_current(
        &self,
        selected: &Generation,
        id: &str,
        expected: Option<&Value>,
    ) -> io::Result<Arc<SessionLog>> {
        let mut file = File::open(&selected.path)?;
        let revision = physical_revision(&file)?;
        {
            let mut state = self.state()?;
            if let Some(index) = state
                .snapshots
                .iter()
                .position(|entry| entry.path == selected.path)
            {
                let entry = state.snapshots.remove(index).expect("cached snapshot");
                if entry.revision == revision && entry.log.header()["id"] == id {
                    if let Some(expected) = expected {
                        check_identity(entry.log.header(), expected)?;
                    }
                    let log = entry.log.clone();
                    state.snapshots.push_front(entry);
                    return Ok(log);
                }
            }
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let still_current =
            File::open(&selected.path).and_then(|current| physical_revision(&current));
        if matches!(&still_current, Ok(current) if *current != revision)
            || matches!(&still_current, Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session log changed during read",
            ));
        }
        still_current?;
        let log = Arc::new(resume::scan(&bytes, selected.encoding)?.log);
        verify(&self.0.root, id, selected, log.header(), expected)?;
        let mut state = self.state()?;
        state.snapshots.retain(|entry| entry.path != selected.path);
        state.snapshots.push_front(CachedLog {
            path: selected.path.clone(),
            revision,
            log: log.clone(),
        });
        state.snapshots.truncate(MAX_CACHED_LOGS);
        Ok(log)
    }

    pub fn open_write(
        &self,
        id: &str,
        expected: Option<&Value>,
    ) -> io::Result<(SessionWriteHandle, SessionLog)> {
        self.open(id, expected, None)
    }

    pub fn open_or_create(
        &self,
        header: &Value,
        require_workspace: bool,
    ) -> io::Result<(SessionWriteHandle, SessionLog)> {
        self.open(
            session_id(header)?,
            require_workspace.then_some(header),
            Some(header),
        )
    }

    fn open(
        &self,
        id: &str,
        expected: Option<&Value>,
        create: Option<&Value>,
    ) -> io::Result<(SessionWriteHandle, SessionLog)> {
        let mut state = self.state()?;
        if state.writers.contains_key(id) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session already has a writer",
            ));
        }
        let catalog = measure_read!(Catalog, Catalog::read(&self.0.root))?;
        if let Some(source) = catalog.find(id)? {
            let (writer, log) = open_selected(&self.0.root, id, source, expected)?;
            state.writers.insert(id.to_owned(), Writer::Durable(writer));
            return Ok((self.handle(id), log));
        }
        let header = create.ok_or_else(missing)?;
        validate_creation(header, None)?;
        Ok(self.register(&mut state, header, id))
    }

    pub fn stat(&self, id: &str) -> io::Result<Option<SessionSnapshot>> {
        if let Some(Writer::Pending(pending)) = self.state()?.writers.get(id) {
            return Ok(Some(pending.snapshot()));
        }
        stat_session(&self.0.root, id)
    }

    pub fn list(&self) -> io::Result<Vec<SessionSnapshot>> {
        // Take the pending snapshot before scanning disk. A concurrent first
        // append cannot make the same ID disappear between these reads.
        let pending: Vec<_> = self
            .state()?
            .writers
            .values()
            .filter_map(|writer| match writer {
                Writer::Pending(pending) => Some(pending.snapshot()),
                Writer::Durable(_) => None,
            })
            .collect();
        let mut sessions = list_sessions(&self.0.root)?;
        let listed: HashSet<_> = sessions
            .iter()
            .map(|entry| entry.header["id"].as_str().unwrap().to_owned())
            .collect();
        sessions.extend(
            pending
                .into_iter()
                .filter(|entry| !listed.contains(entry.header["id"].as_str().unwrap())),
        );
        Ok(sessions)
    }

    /// Flush every open writer, including empty sessions not yet published.
    /// Attempt all writers before reporting failures.
    pub fn flush(&self) -> io::Result<()> {
        let mut state = self.state()?;
        state.snapshots.clear();
        let errors: Vec<_> = state
            .writers
            .iter_mut()
            .filter_map(|(id, writer)| {
                self.write(id, writer, &[], true)
                    .err()
                    .map(|error| format!("{id:?}: {error}"))
            })
            .collect();
        if errors.is_empty() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "session persistence flush failed. {}",
            errors.join(" | ")
        )))
    }

    fn write(
        &self,
        id: &str,
        writer: &mut Writer,
        events: &[Value],
        flush: bool,
    ) -> io::Result<()> {
        for event in events {
            resume::validate_write_event(event)?;
        }
        match writer {
            Writer::Pending(pending) => {
                if flush || !events.is_empty() {
                    validate_batch(events, 0)?;
                    *writer = Writer::Durable(self.materialize(pending, id, events)?);
                }
                Ok(())
            }
            Writer::Durable(writer) => writer.append(events),
        }
    }

    pub fn shutdown(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.closed = true;
        state.writers.clear();
        state.snapshots.clear();
    }

    fn state(&self) -> io::Result<MutexGuard<'_, State>> {
        let state = self
            .0
            .state
            .lock()
            .map_err(|_| io::Error::other("session persistence state poisoned"))?;
        if state.closed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "session persistence is closed",
            ));
        }
        Ok(state)
    }

    fn register(
        &self,
        state: &mut State,
        header: &Value,
        id: &str,
    ) -> (SessionWriteHandle, SessionLog) {
        state.counter += 1;
        let pending = Pending {
            header: header.clone(),
            revision: format!("memory:session-persistence-jsonl:{}", state.counter),
            lease: None,
        };
        let log = pending.log();
        state
            .writers
            .insert(id.to_owned(), Writer::Pending(pending));
        (self.handle(id), log)
    }

    fn handle(&self, id: &str) -> SessionWriteHandle {
        SessionWriteHandle {
            service: self.clone(),
            id: id.to_owned(),
        }
    }

    fn materialize(
        &self,
        pending: &mut Pending,
        id: &str,
        events: &[Value],
    ) -> io::Result<V4SessionWriter> {
        let root = &self.0.root;
        // Serialize native first publications across workspaces, including the
        // case where the first writer also establishes the root's encoding.
        let _creation = SessionWriteLease::acquire(&root.join(".dshr-create"))?;
        let catalog = Catalog::read(root)?;
        if catalog.find(id)?.is_some() {
            return Err(exists());
        }
        let encoding = catalog.encoding.unwrap_or(self.0.default_encoding);
        let artifact = artifact_path(root, &pending.header, encoding)?;
        if pending.lease.is_none() {
            let directory = artifact.parent().expect("session directory");
            pending.lease = Some(SessionWriteLease::acquire(directory)?);
        }
        let file = V4SessionWriter::publish_initial(&artifact, encoding, &pending.header, events)?;
        let lease = pending.lease.take().expect("held first-write lease");
        Ok(V4SessionWriter::from_file(
            file,
            lease,
            encoding,
            events.len(),
        ))
    }
}

/// The single writer owned by a persistence instance for an ID.
pub struct SessionWriteHandle {
    service: SessionPersistence,
    id: String,
}

impl SessionWriteHandle {
    pub fn append(&mut self, events: &[Value]) -> io::Result<()> {
        self.write(events, false)
    }

    /// A durability barrier that also publishes an explicitly flushed empty session.
    pub fn flush(&mut self) -> io::Result<()> {
        self.write(&[], true)
    }

    pub fn close(self) {}

    fn write(&mut self, events: &[Value], flush: bool) -> io::Result<()> {
        let mut state = self.service.state()?;
        if flush || !events.is_empty() {
            state
                .snapshots
                .retain(|entry| entry.log.header()["id"] != self.id);
        }
        let writer = state
            .writers
            .get_mut(&self.id)
            .expect("owned session writer");
        self.service.write(&self.id, writer, events, flush)
    }
}

impl Drop for SessionWriteHandle {
    fn drop(&mut self) {
        let mut state = self
            .service
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.writers.remove(&self.id);
    }
}

fn validate_creation(header: &Value, inherited_event_count: Option<u64>) -> io::Result<()> {
    crate::migration::validate_header(header, VERSION)?;
    let cut = inherited_event_count.unwrap_or_default();
    if (header["isSeeded"] == true && inherited_event_count.is_none())
        || (header["isSeeded"] == false && cut != 0)
        || cut > MAX_SAFE_INTEGER
    {
        return Err(invalid("invalid inherited event count for session header"));
    }
    Ok(())
}

fn open_selected(
    root: &Path,
    id: &str,
    selected: &Generation,
    expected: Option<&Value>,
) -> io::Result<(V4SessionWriter, SessionLog)> {
    let directory = selected.path.parent().expect("session directory");
    let lease = measure_read!(Lease, SessionWriteLease::acquire(directory))?;
    let selected = measure_read!(
        Generation,
        Generation::entries(directory).and_then(Generation::select)
    )?
    .ok_or_else(missing)?;
    selected.require_regular()?;
    match selected.version {
        VERSION => {
            let (writer, log) =
                V4SessionWriter::open_resumable(&selected.path, selected.encoding, lease)?;
            verify(root, id, &selected, log.header(), expected)?;
            Ok((writer, log))
        }
        0..VERSION => {
            let prepared = prepare(root, &selected, expected, TailPolicy::PhysicalRecovery)?;
            verify(root, id, &selected, prepared.header(), expected)?;
            let (_, file, log) = prepared.publish()?;
            let writer =
                V4SessionWriter::from_file(file, lease, selected.encoding, log.events().len());
            Ok((writer, log))
        }
        version => Err(future_version(version, &selected.path)),
    }
}

fn verify(
    root: &Path,
    id: &str,
    source: &Generation,
    header: &Value,
    expected: Option<&Value>,
) -> io::Result<()> {
    if let Some(expected) = expected {
        check_identity(header, expected)?;
    }
    check_path(root, source, header, Some(id))
}

fn session_id(header: &Value) -> io::Result<&str> {
    header["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("missing session id"))
}

fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "no session artifact")
}

fn exists() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "a session with this ID already exists",
    )
}
