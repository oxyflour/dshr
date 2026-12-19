use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dshr_plugin_host::{TitleChange, TitleProviderSettings, validate_todo_event};
use dshr_session_log::{SessionLog, VERSION};
use serde_json::{Value, json};

use crate::inbox::Inbox;
use crate::permission::{ApprovalPolicy, PermissionConfig, Permissions, SandboxMode};
use crate::persistence::{PersistenceBackend, PersistenceWriter};
use crate::{SessionProjections, invalid, new_id, now};

#[derive(Clone)]
pub struct SessionLocation {
    id: String,
    workspace: PathBuf,
    require_workspace: bool,
    persistence: PersistenceBackend,
    parent: Option<(String, u64)>,
}

impl SessionLocation {
    /// When the workspace is implicit it is used only for a new session or
    /// when a stored session has no workspace of its own.
    pub fn new(
        persistence: PersistenceBackend,
        workspace: &Path,
        id: String,
        require_workspace: bool,
    ) -> io::Result<Self> {
        if id.is_empty() {
            return Err(invalid("session id is empty"));
        }
        Ok(Self {
            id,
            workspace: std::path::absolute(workspace)?,
            require_workspace,
            persistence,
            parent: None,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    fn header(&self) -> io::Result<Value> {
        let cwd = self
            .workspace
            .to_str()
            .ok_or_else(|| invalid("workspace path is not Unicode"))?;
        let mut header = json!({"type": "session", "version": VERSION, "id": self.id,
            "createdAt": now(), "cwd": cwd, "isSeeded": false, "delegationDepth": 0});
        if let Some((parent, depth)) = &self.parent {
            header["origin"] = json!("subagent");
            header["parentSession"] = json!(parent);
            header["delegationDepth"] = json!(depth);
        }
        Ok(header)
    }

    pub fn read(&self) -> io::Result<Arc<SessionLog>> {
        if self.require_workspace {
            self.persistence.read(&self.id, Some(&self.header()?))
        } else {
            self.persistence.read(&self.id, None)
        }
    }

    pub fn projections(&self) -> io::Result<Value> {
        let expected = self.require_workspace.then(|| self.header()).transpose()?;
        self.persistence
            .read_projections(&self.id, expected.as_ref())
    }
}

pub struct Session {
    location: SessionLocation,
    writer: PersistenceWriter,
    header: Arc<Value>,
    events: Vec<Value>,
    local_start: usize,
    pub(crate) projections: SessionProjections,
    pub(crate) inbox: Inbox,
    has_image_offloads: bool,
    pub(crate) omit_subagent_closing_text: bool,
}

pub(crate) struct ProgramGrants<'a> {
    pub(crate) tools: &'a BTreeSet<String>,
    pub(crate) todo_parallel: Option<bool>,
    pub(crate) delivery_receipts: &'a BTreeMap<String, Value>,
    pub(crate) native_events: &'a BTreeSet<usize>,
}

/// Authority to create a direct child without sharing the parent's log writer.
pub struct ChildSpawnScope {
    persistence: PersistenceBackend,
    workspace: PathBuf,
    canonical_workspace: PathBuf,
    cwd: PathBuf,
    parent: String,
    depth: u64,
    mode: Option<SandboxMode>,
    preset: Option<String>,
}

impl Session {
    /// Publish a fresh delegated session with a bounded working directory and no approval requests.
    pub fn open_spawned(
        &self,
        label: &str,
        requested_cwd: Option<&Path>,
        max_depth: u64,
    ) -> io::Result<Self> {
        self.open_delegated(label, requested_cwd, max_depth, false, None)
    }

    /// Publish an independent child seeded through the parent's last settled turn.
    pub fn open_forked(
        &self,
        label: &str,
        requested_cwd: Option<&Path>,
        max_depth: u64,
    ) -> io::Result<Self> {
        self.open_delegated(label, requested_cwd, max_depth, true, None)
    }

    /// Create a child whose frozen model and tool restriction can be restored from v4.
    pub fn open_continuable(
        &self,
        label: &str,
        requested_cwd: Option<&Path>,
        max_depth: u64,
        fork: bool,
        composition: &Value,
    ) -> io::Result<Self> {
        self.open_delegated(label, requested_cwd, max_depth, fork, Some(composition))
    }

    fn open_delegated(
        &self,
        label: &str,
        requested_cwd: Option<&Path>,
        max_depth: u64,
        fork: bool,
        composition: Option<&Value>,
    ) -> io::Result<Self> {
        let scope = self.child_spawn_scope(requested_cwd, max_depth)?;
        let inherited = if fork {
            self.events
                .iter()
                .rposition(|event| event["type"] == "turn/end")
                .map_or(&[][..], |end| &self.events[..=end])
        } else {
            &[]
        };
        scope.open(label, fork, inherited, composition)
    }

    /// Capture the current permission and workspace scope for a direct child.
    pub fn child_spawn_scope(
        &self,
        requested_cwd: Option<&Path>,
        max_depth: u64,
    ) -> io::Result<ChildSpawnScope> {
        let depth = match self.header.get("delegationDepth") {
            None => 0,
            Some(value) => value
                .as_u64()
                .ok_or_else(|| invalid("invalid stored delegation depth"))?,
        };
        let child_depth = depth
            .checked_add(1)
            .filter(|&depth| depth <= max_depth && depth < 1 << 53)
            .ok_or_else(|| {
                invalid(format!(
                    "subagent depth {} exceeds maxDepth {max_depth}",
                    depth.saturating_add(1)
                ))
            })?;
        let permissions = self.permissions()?;
        if permissions.preset == Some("auto") {
            return Err(invalid(
                "this delegated permission scope requires the original DSH runner",
            ));
        }
        let unrestricted = permissions.sandbox_mode() == SandboxMode::FullAccess;
        let workspace = self.workspace().canonicalize()?;
        let cwd = match self.recorded_working_directory()? {
            Some(path) => match path.canonicalize() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => workspace.clone(),
                result => result?,
            },
            None => workspace.clone(),
        };
        if (!unrestricted && !cwd.starts_with(&workspace)) || !cwd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "parent working directory is outside the delegated workspace",
            ));
        }
        let cwd = match requested_cwd {
            Some(path) => crate::win_file::resolve_file_path(&cwd, path)?.canonicalize()?,
            None => cwd,
        };
        if (!unrestricted && !cwd.starts_with(&workspace)) || !cwd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "child working directory must be a directory inside the delegated workspace",
            ));
        }
        Ok(ChildSpawnScope {
            persistence: self.location.persistence.clone(),
            workspace: self.workspace().to_path_buf(),
            canonical_workspace: workspace,
            cwd,
            parent: self.id().to_owned(),
            depth: child_depth,
            mode: permissions.mode,
            preset: permissions.preset.map(str::to_owned),
        })
    }
}

impl ChildSpawnScope {
    pub fn spawn(&self, label: &str) -> io::Result<Session> {
        if self.workspace.canonicalize()? != self.canonical_workspace
            || self.cwd.canonicalize()? != self.cwd
            || !self.cwd.is_dir()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "delegated working directory or workspace changed",
            ));
        }
        self.open(label, false, &[], None)
    }

    fn open(
        &self,
        label: &str,
        fork: bool,
        inherited: &[Value],
        composition: Option<&Value>,
    ) -> io::Result<Session> {
        let mut location =
            SessionLocation::new(self.persistence.clone(), &self.workspace, new_id()?, true)?;
        location.parent = Some((self.parent.clone(), self.depth));
        let provider = if fork { "fork" } else { "spawn" };
        let mut descriptor =
            json!({"version":3, "mode":"one-shot", "provider":provider, "label":label});
        if let Some(composition) = composition {
            descriptor["mode"] = json!("continuable");
            for key in [
                "agentProvider",
                "agentModel",
                "agentReasoningEffort",
                "toolFilter",
            ] {
                if let Some(value) = composition.get(key) {
                    descriptor[key] = value.clone();
                }
            }
        }
        let mut records = vec![json!({"type":"subagent/descriptor", "data":descriptor})];
        if let Some(routes) =
            composition.and_then(|composition| composition.get("modelSelectionPolicy"))
            && !inherited
                .iter()
                .any(|event| event["type"] == crate::subagent_models::POLICY_EVENT)
        {
            records.push(json!({"type":crate::subagent_models::POLICY_EVENT,"data":{"allowedModels":routes}}));
        }
        if !inherited.is_empty()
            && let Some(preset) = &self.preset
        {
            records.push(json!({"type":"permission/preset", "data":{"preset":preset}}));
        }
        if let Some(mode) = self.mode {
            records.push(
                json!({"type":"sandbox/mode", "data":{"mode":mode.name(),"source":"delegation"}}),
            );
        }
        records.push(
            json!({"type":"approval/policy", "data":{"policy":"never", "source":"delegation"}}),
        );
        if self.cwd != self.canonical_workspace || !inherited.is_empty() {
            records.push(json!({"type":"working-directory/change", "data":{
                "cwd":crate::win_file::unprefixed(&self.cwd)?,
            }}));
        }
        if inherited.is_empty() {
            let mut child = Session::open(location)?;
            child.commit(records)?;
            return Ok(child);
        }
        let mut header = location.header()?;
        header["isSeeded"] = json!(true);
        let mut events = Vec::with_capacity(inherited.len() + 1 + records.len());
        events.extend_from_slice(inherited);
        let marker = json!({"type":"session/end-seed", "data":{"inherited":true}});
        let inherited_inbox = Inbox::restore(inherited)?;
        events.extend(number_events(
            std::iter::once(marker)
                .chain(inherited_inbox.cancel_pending())
                .chain(records),
            inherited.len(),
        ));
        let log = SessionLog::from_snapshot(header, events)?;
        let writer = location.persistence.create_seeded(&log, inherited.len())?;
        Session::from_log(location, writer, log)
    }
}

impl Session {
    pub fn publish_continuable_child(&mut self, child: &mut Session, name: &str) -> io::Result<()> {
        self.publish_subagent_child(child, Some(name))
    }

    pub(crate) fn publish_one_shot_child(&mut self, child: &mut Session) -> io::Result<()> {
        self.publish_subagent_child(child, None)
    }

    fn publish_subagent_child(
        &mut self,
        child: &mut Session,
        name: Option<&str>,
    ) -> io::Result<()> {
        let mode = if name.is_some() {
            "continuable"
        } else {
            "one-shot"
        };
        let label = child.delegation_descriptor()["label"]
            .as_str()
            .ok_or_else(|| invalid("child has no label"))?
            .to_owned();
        let timestamp = child.header["createdAt"]
            .as_u64()
            .ok_or_else(|| invalid("child has no creation time"))?;
        if child.header["parentSession"] != self.id()
            || child.delegation_descriptor()["mode"] != mode
        {
            return Err(invalid("child is outside the active parent"));
        }
        child.writer.flush()?;
        let mut fact = json!({"version":1, "childId":child.id(), "childCreatedAt":timestamp,
            "mode":mode, "label":label});
        if let Some(name) = name {
            fact["version"] = json!(3);
            fact["name"] = json!(name);
        }
        self.commit(vec![json!({"type":"subagent/catalog", "data":fact})])?;
        self.writer.flush()
    }

    /// Reopen a known direct descendant and check its stored delegation scope under the lease.
    pub fn reopen_continuable_child(&self, id: &str) -> io::Result<Self> {
        let fact = self
            .local_events()
            .iter()
            .find(|event| event["type"] == "subagent/catalog" && event["data"]["childId"] == id)
            .map(|event| &event["data"]);
        let Some(fact) = fact.filter(|fact| fact["version"] == 3 && fact["mode"] == "continuable")
        else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "target is outside this resumable subagent tree",
            ));
        };
        let mut location = SessionLocation::new(
            self.location.persistence.clone(),
            self.workspace(),
            id.into(),
            true,
        )?;
        location.parent = Some((self.id().to_owned(), 1));
        let child = Self::open_existing(location)?;
        let permissions = child.permissions()?;
        let parent = self.permissions()?;
        if child.header["origin"] != "subagent"
            || child.header["parentSession"] != self.id()
            || child.header["delegationDepth"] != 1
            || self.header["origin"] == "subagent"
            || parent.preset == Some("auto")
            || (parent.mode == Some(SandboxMode::ReadOnly) && permissions.mode != parent.mode)
        {
            return Err(unsupported_subagent());
        }
        child.check_continuation_scope(self.workspace(), fact)?;
        Ok(child)
    }

    /// Restore a desktop-addressed child under its own write lease. Ancestor logs are read-only.
    pub(crate) fn open_interactive_child(
        persistence: PersistenceBackend,
        workspace: &Path,
        root: &str,
        id: &str,
    ) -> io::Result<Self> {
        let location = SessionLocation::new(persistence.clone(), workspace, id.into(), true)?;
        let child = Self::open_existing(location)?;
        let mut header = child.header.clone();
        let mut mode = child.permissions()?.sandbox_mode();
        let mut seen = HashSet::from([id.to_owned()]);
        loop {
            let parent_id = header["parentSession"]
                .as_str()
                .ok_or_else(outside_subagent_tree)?;
            if header["origin"] != "subagent" || !seen.insert(parent_id.to_owned()) {
                return Err(outside_subagent_tree());
            }
            let parent =
                SessionLocation::new(persistence.clone(), workspace, parent_id.into(), true)?
                    .read()?;
            let local = &parent.events()[parent.inherited_event_count()?..];
            let fact = local
                .iter()
                .find_map(|event| {
                    let fact = &event["data"];
                    (event["type"] == "subagent/catalog" && fact["childId"] == header["id"])
                        .then_some(fact)
                })
                .ok_or_else(outside_subagent_tree)?;
            let parent_scope = SessionProjections::restore(parent.events());
            let parent_permissions = parent_scope.permissions(parent.events())?;
            let parent_mode = parent_permissions.sandbox_mode();
            if parent_permissions.preset == Some("auto")
                || mode > parent_mode
                || header["delegationDepth"].as_u64()
                    != parent.header()["delegationDepth"]
                        .as_u64()
                        .unwrap_or(0)
                        .checked_add(1)
                || fact["childCreatedAt"] != header["createdAt"]
            {
                return Err(unsupported_subagent());
            }
            if header["id"] == id {
                if fact["mode"] != "continuable"
                    || !matches!(fact["version"].as_u64(), Some(0 | 1 | 3))
                {
                    return Err(unsupported_subagent());
                }
                child.check_continuation_scope(workspace, fact)?;
            }
            if parent_id == root {
                return if parent.header()["origin"] == "subagent" {
                    Err(outside_subagent_tree())
                } else {
                    Ok(child)
                };
            }
            header = Arc::new(parent.header().clone());
            mode = parent_mode;
        }
    }

    pub(crate) fn reopen_interactive_descendant(&self, id: &str) -> io::Result<Self> {
        self.restore_interactive_tree_member(self.id(), id)
    }

    pub(crate) fn restore_interactive_tree_member(&self, root: &str, id: &str) -> io::Result<Self> {
        Self::open_interactive_child(
            self.location.persistence.clone(),
            self.workspace(),
            root,
            id,
        )
    }

    pub(crate) fn read_workspace_session(&self, id: &str) -> io::Result<Arc<SessionLog>> {
        SessionLocation::new(
            self.location.persistence.clone(),
            self.workspace(),
            id.into(),
            true,
        )?
        .read()
    }

    fn check_continuation_scope(&self, workspace: &Path, fact: &Value) -> io::Result<()> {
        let descriptor = self.delegation_descriptor();
        let permissions = self.permissions()?;
        let workspace = workspace.canonicalize()?;
        let cwd = self
            .recorded_working_directory()?
            .unwrap_or(self.workspace())
            .canonicalize()?;
        if self.header["createdAt"] != fact["childCreatedAt"]
            || !self.header["agentPreset"].is_null()
            || self
                .local_events()
                .iter()
                .any(|event| event["type"] == "agent-preset/selected")
            || descriptor["version"] != 3
            || descriptor["mode"] != "continuable"
            || descriptor["label"] != fact["label"]
            || permissions.policy != Some(ApprovalPolicy::Never)
            || permissions.preset == Some("auto")
            || self.workspace().canonicalize()? != workspace
            || (permissions.sandbox_mode() != SandboxMode::FullAccess
                && !cwd.starts_with(workspace))
            || !cwd.is_dir()
        {
            Err(unsupported_subagent())
        } else {
            Ok(())
        }
    }

    pub fn delegation_descriptor(&self) -> &Value {
        self.local_events()
            .iter()
            .find(|event| event["type"] == "subagent/descriptor")
            .map_or(&Value::Null, |event| &event["data"])
    }

    /// Acknowledge a relay only after the recipient's own writer has flushed it.
    pub fn accept_delegated_message(&mut self, message: Value, idle: bool) -> io::Result<()> {
        let starts_turn =
            idle && (self.header["origin"] != "subagent" || self.inbox.has_turn_inputs());
        self.queue_background_messages(vec![message], starts_turn)?;
        self.writer.flush()
    }

    /// Deliver messages only at a step or idle checkpoint owned by this session's driver.
    pub fn queue_background_messages(
        &mut self,
        messages: Vec<Value>,
        idle: bool,
    ) -> io::Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let event = if idle {
            self.inbox.enqueue_turn(messages)
        } else {
            self.inbox.enqueue_step(messages)
        };
        self.commit(vec![event])?;
        Ok(())
    }

    pub fn pending_step_message_ids(&self) -> Vec<String> {
        self.inbox.step_message_ids()
    }
    /// Open and restore under the write lease, or defer publication until a first write.
    pub fn open(location: SessionLocation) -> io::Result<Self> {
        Self::open_with(location, true)
    }

    pub fn open_existing(location: SessionLocation) -> io::Result<Self> {
        Self::open_with(location, false)
    }

    pub(crate) fn open_desktop(
        location: SessionLocation,
        create: bool,
        cancellation: Option<&crate::Cancellation>,
    ) -> io::Result<Self> {
        let deadline = Instant::now() + Duration::from_millis(350);
        loop {
            if let Some(cancellation) = cancellation {
                cancellation.check()?;
            }
            match Self::open_with(location.clone(), create) {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    // A desktop job checkpoint may hold the lease briefly between turns.
                    std::thread::sleep(Duration::from_millis(15));
                }
                result => return result,
            }
        }
    }

    pub(crate) fn desktop_background_location(&self) -> io::Result<SessionLocation> {
        let mut location = self.location.clone();
        let PersistenceBackend::Rust(store) = &location.persistence else {
            return Err(invalid(
                "Desktop background work requires the native session store",
            ));
        };
        location.persistence = PersistenceBackend::Rust(store.independent());
        Ok(location)
    }

    pub(crate) fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }

    fn open_with(location: SessionLocation, create: bool) -> io::Result<Self> {
        #[cfg(feature = "agent-phase-timings")]
        let _timer = crate::diagnostics::Timer::start(|timings| &mut timings.session_open);
        let header = location.header()?;
        let (writer, log) = location.persistence.open_write(
            &location.id,
            location.require_workspace.then_some(&header),
            create.then_some(&header),
        )?;
        Self::from_log(location, writer, log)
    }

    fn from_log(
        mut location: SessionLocation,
        writer: PersistenceWriter,
        log: SessionLog,
    ) -> io::Result<Self> {
        if let Some(workspace) = log.header()["cwd"].as_str() {
            location.workspace = workspace.into();
        }
        let projections = crate::measure_phase!(
            projection_restore,
            SessionProjections::restore(log.events())
        );
        let local_start = if log.header()["isSeeded"] == true {
            log.inherited_event_count()? + 1
        } else {
            0
        };
        let inbox = Inbox::restore(log.events())?;
        let has_image_offloads = log
            .events()
            .iter()
            .any(|event| event["type"] == crate::image_offload::EVENT);
        Ok(Self {
            location,
            writer,
            header: Arc::new(log.header().clone()),
            events: log.into_events(),
            local_start,
            projections,
            inbox,
            has_image_offloads,
            omit_subagent_closing_text: false,
        })
    }

    pub fn id(&self) -> &str {
        self.location.id()
    }

    pub fn workspace(&self) -> &Path {
        &self.location.workspace
    }

    pub fn visible_events(&self) -> io::Result<Vec<&Value>> {
        visible_surface(&self.events)
    }

    pub fn plan_mode_status(&self) -> (bool, bool) {
        self.projections.plan_mode_status()
    }

    pub(crate) fn has_image_offloads(&self) -> bool {
        self.has_image_offloads
    }

    pub(crate) fn prepare_turn(&self) -> io::Result<(u64, Vec<Value>)> {
        crate::measure_phase!(
            turn_recovery,
            self.projections.recovery.prepare(&self.events)
        )
    }

    pub fn recorded_working_directory(&self) -> io::Result<Option<&Path>> {
        self.projections.recorded_directory(&self.events)
    }

    pub fn projections(&self) -> io::Result<Value> {
        self.projections.snapshot(&self.header, &self.events)
    }

    pub(crate) fn permissions(&self) -> io::Result<Permissions<'_>> {
        self.projections.permissions(&self.events)
    }

    pub(crate) fn inherits_default_permission(&self) -> io::Result<bool> {
        Ok(crate::interactive_sessions::inherits_default_permission(
            &self.header,
            &self.events,
            &self.projections,
            &self.permissions()?,
        ))
    }

    pub fn sandbox_mode(&self) -> io::Result<crate::SandboxMode> {
        Ok(self.permissions()?.sandbox_mode())
    }

    /// Apply optional command-line permission overrides under the write lease.
    pub fn configure_permissions(
        &mut self,
        config: &PermissionConfig,
        preset: Option<&str>,
        policy: Option<ApprovalPolicy>,
    ) -> io::Result<bool> {
        let current = self.permissions()?;
        let records = self.permission_updates(&current, config, preset, policy)?;
        let configured = !records.is_empty()
            || current.mode.is_some()
            || current.policy.is_some()
            || current.preset.is_some();
        if !records.is_empty() {
            self.commit(records)?;
        }
        Ok(configured)
    }

    pub(crate) fn permission_updates(
        &self,
        current: &Permissions<'_>,
        config: &PermissionConfig,
        preset: Option<&str>,
        policy: Option<ApprovalPolicy>,
    ) -> io::Result<Vec<Value>> {
        current.update(
            config,
            preset,
            policy,
            self.header["isSeeded"] == true || self.projections.has_seed_boundary(),
        )
    }

    pub fn restore_workspace_directory(&mut self) -> io::Result<()> {
        let cwd = self.workspace().to_owned();
        let previous = self.recorded_working_directory()?.map(Path::to_owned);
        self.record_working_directory(&cwd, previous.as_deref(), true)
    }

    /// Commit an authorized directory and optionally queue its model-visible notice.
    pub fn record_working_directory(
        &mut self,
        next: &Path,
        previous: Option<&Path>,
        recovered: bool,
    ) -> io::Result<()> {
        let cwd = next
            .to_str()
            .filter(|_| next.is_absolute())
            .ok_or_else(|| invalid("working directory must be an absolute Unicode path"))?;
        let mut records = vec![json!({"type": "working-directory/change", "data": {"cwd": cwd}})];
        if let Some(previous) = previous {
            let previous = serde_json::to_string(
                previous
                    .to_str()
                    .ok_or_else(|| invalid("invalid previous working directory"))?,
            )?;
            let next = serde_json::to_string(cwd)?;
            let text = if recovered {
                format!(
                    "The working directory {previous} is unavailable. The working directory is now {next}."
                )
            } else {
                format!("The working directory changed from {previous} to {next}.")
            };
            records.push(self.inbox.enqueue_step(vec![json!({
                "id": new_id()?, "role": "user", "source": {"kind": "working-directory"},
                "content": [{"type": "text", "text": text}],
            })]));
        }
        self.commit(records)?;
        Ok(())
    }

    pub fn events(&self) -> &[Value] {
        &self.events
    }

    pub fn local_events(&self) -> &[Value] {
        &self.events[self.local_start..]
    }

    pub fn inherited_event_count(&self) -> usize {
        self.local_start.saturating_sub(1)
    }

    pub(crate) fn open_turn_events(&self) -> Option<&[Value]> {
        self.projections
            .recovery
            .open_turn_start()
            .map(|start| &self.events[start + 1..])
    }

    /// Record that results from a departed desktop job owner are unavailable.
    pub(crate) fn settle_unavailable_desktop_jobs(&mut self) -> io::Result<()> {
        let mut open = BTreeMap::new();
        for event in &self.events {
            let data = &event["data"];
            if data["owner"] != self.id() || data["kind"] != "pwsh" {
                continue;
            }
            if let Some(id) = data["jobId"].as_str() {
                match event["type"].as_str() {
                    Some("job/registered") => {
                        open.insert(id, data);
                    }
                    Some("job/settled") => {
                        open.remove(id);
                    }
                    _ => (),
                }
            }
        }
        let settled = open
            .into_values()
            .map(|registered| {
                let mut data = registered.clone();
                data["finishedAt"] = json!(now());
                data["status"] = json!("failed");
                data["cause"] = json!("teardown");
                data["producerReported"] = json!(false);
                data["detail"] = json!("Desktop job owner is no longer available.");
                json!({"type":"job/settled","data":data})
            })
            .collect::<Vec<_>>();
        if settled.is_empty() {
            return Ok(());
        }
        self.record_job_checkpoint(0, None, settled, Vec::new(), false, &BTreeMap::new())?;
        self.flush()
    }

    /// Commit the scoped job owner's lifecycle events and deliver notices at a turn boundary.
    pub(crate) fn record_job_checkpoint(
        &mut self,
        start: usize,
        call: Option<(&crate::ToolCall, &str)>,
        mut events: Vec<Value>,
        mut notices: Vec<Value>,
        wake: bool,
        workflows: &BTreeMap<String, BTreeSet<String>>,
    ) -> io::Result<Option<String>> {
        let Some(prior) = self.events.get(start..) else {
            return Err(invalid("invalid job checkpoint position"));
        };
        for (index, event) in events.iter().enumerate() {
            let data = &event["data"];
            let earlier = prior.iter().chain(&events[..index]);
            if event["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("tool-workflow/"))
            {
                validate_background_workflow_event(
                    event,
                    earlier,
                    call.map(|(call, _)| call),
                    workflows,
                )?;
                continue;
            }
            let kind = data["kind"].as_str();
            let id = data["jobId"]
                .as_str()
                .and_then(|id| kind.and_then(|kind| id.strip_prefix(kind)))
                .and_then(|id| id.strip_prefix('-'));
            if event.as_object().is_none_or(|object| object.len() != 2)
                || id.is_none_or(|id| {
                    id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                || data["owner"] != self.id()
                || !matches!(kind, Some("pwsh" | "workflow"))
                || data["label"].as_str().is_none()
                || data["startedAt"].as_u64().is_none()
            {
                return Err(invalid("invalid job identity or event envelope"));
            }
            let previous = earlier.clone().rev().find(|event| {
                matches!(
                    event["type"].as_str(),
                    Some("job/registered" | "job/settled")
                ) && event["data"]["jobId"] == data["jobId"]
            });
            let valid = match event["type"].as_str() {
                Some("job/registered") => {
                    call.is_some_and(|(call, root)| {
                        kind == Some(call.name.as_str())
                            && serde_json::from_str::<Value>(&call.arguments).is_ok_and(|args| {
                                if kind == Some("workflow") {
                                    args["run_in_background"] == true
                                        && args["meta"]["name"] == data["label"]
                                } else {
                                    args["command"] == data["label"]
                                }
                            })
                            && data["toolCall"]
                                == json!({
                                    "callId": call.id, "rootCallId": root,
                                })
                    }) && data.as_object().is_some_and(|data| data.len() == 6)
                        && previous.is_none()
                }
                Some("job/settled") => {
                    data["finishedAt"].as_u64().is_some()
                        && data["producerReported"].is_boolean()
                        && matches!(
                            data["status"].as_str(),
                            Some("completed" | "failed" | "killed")
                        )
                        && matches!(
                            data["cause"].as_str(),
                            Some("producer" | "kill" | "teardown")
                        )
                        && data.get("detail").is_none_or(Value::is_string)
                        && previous.is_some_and(|registered| {
                            registered["type"] == "job/registered"
                                && registered["data"].as_object().is_some_and(|identity| {
                                    identity.iter().all(|(key, value)| data[key] == *value)
                                        && data.as_object().is_some_and(|data| {
                                            data.len()
                                                == identity.len()
                                                    + 4
                                                    + usize::from(data.contains_key("detail"))
                                        })
                                })
                        })
                }
                _ => false,
            };
            if !valid {
                return Err(invalid(
                    "job lifecycle does not match an authorized tool call",
                ));
            }
        }
        let mut wake_id = None;
        if !notices.is_empty() {
            if notices.iter().any(|message| {
                message.as_object().is_none_or(|message| message.len() != 4)
                    || message["id"].as_str().is_none_or(str::is_empty)
                    || message["role"] != "user"
                    || message["source"]["kind"] != "tool-jobs"
                    || message["source"]["form"] != "notice"
                    || message["source"]["summary"].as_str().is_none()
                    || message["content"].as_array().is_none_or(|content| {
                        !matches!(content.as_slice(), [block] if block["type"] == "text" && block["text"].is_string())
                    })
            }) {
                return Err(invalid("invalid PowerShell completion notice"));
            }
            if wake {
                let first = notices.remove(0);
                wake_id = first["id"].as_str().map(str::to_owned);
                events.push(self.inbox.enqueue_turn(vec![first]));
            }
            if !notices.is_empty() {
                events.push(self.inbox.enqueue_step(notices));
            }
        }
        if !events.is_empty() {
            self.commit(events)?;
        }
        Ok(wake_id)
    }

    pub fn header(&self) -> &Value {
        &self.header
    }

    pub(crate) fn has_title(&self) -> bool {
        self.projections.has_title()
    }

    /// This handle identifies the exact session opened under the current write lease.
    pub fn shared_header(&self) -> Arc<Value> {
        self.header.clone()
    }

    /// Confirm a compatibility checkpoint under this session's active write lease.
    pub fn commit_title_checkpoint(
        &mut self,
        start: u64,
        events: Vec<Value>,
        change: TitleChange<'_>,
        max_title_bytes: usize,
    ) -> io::Result<u64> {
        self.commit_plugin_checkpoint(start, events, "session/title", |prior_events, data| {
            let valid_source = match change {
                TitleChange::Rename(_) => {
                    data["source"] == json!({"kind": "user"}) && data["messageSeqs"] == json!([])
                }
                TitleChange::Refresh => {
                    data["source"] == json!({"kind": "fallback"})
                        && matches!(data["messageSeqs"].as_array().map(Vec::as_slice), Some([source]) 
                        if source.as_u64().and_then(|seq| usize::try_from(seq).ok()).and_then(|seq| prior_events.get(seq)).is_some_and(|prior|
                            prior["type"] == "user/message" && prior["data"]["source"]["kind"] == "user"))
                }
            };
            if data["title"].as_str().is_none_or(|title| title.is_empty() || title.len() > max_title_bytes)
                || !valid_source
            {
                return Err(invalid("invalid live JS title event for this session"));
            }
            Ok(())
        })
    }

    /// A title provider can record a fallback, its auxiliary request, and one result.
    pub fn commit_title_provider_checkpoint(
        &mut self,
        start: u64,
        events: Vec<Value>,
        operation_start: usize,
        max_title_bytes: usize,
        provider: &TitleProviderSettings,
    ) -> io::Result<u64> {
        if start != self.events.len() as u64
            || operation_start > self.events.len()
            || self.events.len() - operation_start + events.len() > 3
        {
            return Err(invalid("invalid title provider checkpoint position"));
        }
        for (offset, event) in events.iter().enumerate() {
            validate_checkpoint_envelope(event, start + offset as u64)?;
            crate::title_checkpoint::validate(
                &self.events[..operation_start],
                self.events[operation_start..]
                    .iter()
                    .chain(&events[..offset]),
                event,
                max_title_bytes,
                provider,
            )?;
        }
        if !events.is_empty() {
            self.writer.append(&events)?;
            self.events.extend(events);
            self.projections.advance(&self.events)?;
        }
        self.writer.flush()?;
        Ok(self.events.len() as u64)
    }

    pub fn write_todos(
        &mut self,
        call_id: &str,
        todos: Value,
        allow_parallel: bool,
    ) -> io::Result<()> {
        let next = self.events.len() as u64;
        let event =
            json!({"type": "todo/write", "seq": next, "time": now(), "data": {"todos": todos}});
        self.commit_todo_checkpoint(next, vec![event], call_id, allow_parallel)?;
        Ok(())
    }

    pub fn commit_todo_checkpoint(
        &mut self,
        start: u64,
        events: Vec<Value>,
        call_id: &str,
        allow_parallel: bool,
    ) -> io::Result<u64> {
        if !self.events.last().is_some_and(|event| {
            event["type"] == "tool/call"
                && event["data"]["callId"] == call_id
                && event["data"]["name"] == "todo_write"
        }) {
            return Err(invalid(
                "todo checkpoint does not match the active tool call",
            ));
        }
        self.commit_plugin_checkpoint(start, events, "todo/write", |_, data| {
            validate_todo_event(data, allow_parallel)
        })
    }

    pub fn confirm_shared_tool_checkpoint(
        &mut self,
        call: &crate::ToolCall,
        next: usize,
    ) -> io::Result<usize> {
        let pending = self
            .events
            .iter()
            .rev()
            .take_while(|event| event["type"] != "step/start")
            .find(|event| {
                event["data"]["callId"] == call.id
                    || event["data"]["message"]["toolCallId"] == call.id
            });
        if next != self.events.len()
            || !pending.is_some_and(|event| {
                event["type"] == "tool/call" && event["data"]["name"] == call.name
            })
        {
            return Err(invalid(
                "shared session flush does not match the active tool and cursor",
            ));
        }
        self.writer.flush()?;
        Ok(next)
    }

    pub fn commit_team_startup(
        &mut self,
        start: u64,
        events: Vec<Value>,
        enable_on_startup: bool,
    ) -> io::Result<u64> {
        self.commit_plugin_checkpoint(start, events, "team/mode", |prior, data| {
            if enable_on_startup && prior.is_empty() && *data == json!({"enabled": true}) {
                Ok(())
            } else {
                Err(invalid("unexpected Team mode change"))
            }
        })
    }

    pub(crate) fn team_mode(&self) -> Option<bool> {
        self.local_events()
            .iter()
            .rfind(|event| event["type"] == "team/mode")
            .and_then(|event| event["data"]["enabled"].as_bool())
            .or_else(|| {
                self.local_events()
                    .iter()
                    .any(|event| {
                        event["type"] == "team/task" && event["data"]["teamId"] == self.id()
                    })
                    .then_some(true)
            })
    }

    pub(crate) fn set_team_mode(&mut self, enabled: bool) -> io::Result<bool> {
        if self.header()["origin"] == "subagent" {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "change Team mode from the root Session",
            ));
        }
        if self.team_mode().unwrap_or(false) == enabled {
            return Ok(false);
        }
        self.commit(vec![
            json!({"type":"team/mode", "data":{"enabled":enabled}}),
        ])?;
        Ok(true)
    }

    pub fn workflow_sandbox(&self, call: &crate::ToolCall) -> io::Result<SandboxMode> {
        self.scoped_program_sandbox(call, "workflow")
    }

    pub fn program_sandbox(&self, call: &crate::ToolCall) -> io::Result<SandboxMode> {
        self.scoped_program_sandbox(call, "run_code")
    }

    fn scoped_program_sandbox(
        &self,
        call: &crate::ToolCall,
        name: &str,
    ) -> io::Result<SandboxMode> {
        if call.name != name
            || !self.events.last().is_some_and(|event| {
                event["type"] == "tool/call"
                    && event["data"]["callId"] == call.id
                    && event["data"]["name"] == call.name
            })
        {
            return Err(invalid(format!("{name} is outside its active tool call")));
        }
        match self.permissions()?.mode {
            Some(
                mode @ (SandboxMode::ReadOnly
                | SandboxMode::WorkspaceWrite
                | SandboxMode::FullAccess),
            ) => Ok(mode),
            _ => Err(invalid(format!(
                "{name} requires read-only, workspace-write, or danger-full-access session permissions"
            ))),
        }
    }

    pub fn commit_workflow(
        &mut self,
        start: u64,
        events: Vec<Value>,
        call: &crate::ToolCall,
        known_children: &std::collections::BTreeSet<String>,
    ) -> io::Result<u64> {
        self.workflow_sandbox(call)?;
        if start != self.events.len() as u64 || events.len() > 2 + known_children.len() * 2 {
            return Err(invalid("invalid workflow checkpoint position or length"));
        }
        if !events.is_empty() {
            validate_workflow_events(start, &events, call, known_children)?;
            self.writer.append(&events)?;
            self.events.extend(events);
            self.projections.advance(&self.events)?;
        }
        self.writer.flush()?;
        Ok(self.events.len() as u64)
    }

    pub fn commit_team_task(
        &mut self,
        start: u64,
        events: Vec<Value>,
        call: &crate::ToolCall,
    ) -> io::Result<u64> {
        if !self.events.last().is_some_and(|event| {
            event["type"] == "tool/call"
                && event["data"]["callId"] == call.id
                && event["data"]["name"] == call.name
        }) {
            return Err(invalid(
                "Team checkpoint does not match the active tool call",
            ));
        }
        self.commit_team_board(start, events, call)
    }

    // Used by the Desktop root after authenticating a member or a nested program dispatch.
    pub(crate) fn commit_team_board(
        &mut self,
        start: u64,
        events: Vec<Value>,
        call: &crate::ToolCall,
    ) -> io::Result<u64> {
        let team_id = self.id().to_owned();
        self.commit_plugin_checkpoint(start, events, "team/task", |prior, data| {
            let arguments = serde_json::from_str(&call.arguments)?;
            validate_team_task(prior.iter(), data, &team_id, &call.name, &arguments)
        })
    }

    pub(crate) fn commit_program(
        &mut self,
        first: usize,
        start: u64,
        events: Vec<Value>,
        call: &crate::ToolCall,
        grants: ProgramGrants<'_>,
    ) -> io::Result<u64> {
        if start != self.events.len() as u64 {
            return Err(invalid("invalid PTC checkpoint position"));
        }
        for (offset, event) in events.iter().enumerate() {
            validate_checkpoint_envelope(event, start + offset as u64)?;
        }
        self.program_dispatches(first, &events, call, grants)?;
        if !events.is_empty() {
            self.writer.append(&events)?;
            self.events.extend(events);
            self.projections.advance(&self.events)?;
        }
        self.writer.flush()?;
        Ok(self.events.len() as u64)
    }

    pub(crate) fn verify_program(
        &self,
        first: usize,
        call: &crate::ToolCall,
        grants: ProgramGrants<'_>,
    ) -> io::Result<()> {
        if self.program_dispatches(first, &[], call, grants)? {
            return Err(invalid("run_code returned with unsettled nested calls"));
        }
        Ok(())
    }

    fn program_dispatches(
        &self,
        first: usize,
        events: &[Value],
        call: &crate::ToolCall,
        grants: ProgramGrants<'_>,
    ) -> io::Result<bool> {
        let Some(index) = first.checked_sub(1) else {
            return Err(invalid("missing active run_code call"));
        };
        if call.name != "run_code"
            || !self.events.get(index).is_some_and(|event| {
                event["type"] == "tool/call"
                    && event["data"]["name"] == call.name
                    && event["data"]["callId"] == call.id
            })
        {
            return Err(invalid(
                "PTC checkpoint is outside the active run_code call",
            ));
        }
        struct Dispatch<'a> {
            name: &'a str,
            arguments: &'a Value,
            changed: bool,
            settled: bool,
        }
        let mut dispatches: BTreeMap<&str, Dispatch<'_>> = BTreeMap::new();
        let prefix = format!("{}:ptc:", call.id);
        for (offset, event) in self.events[first..].iter().chain(events).enumerate() {
            if first + offset < self.events.len()
                && grants.native_events.contains(&(first + offset))
            {
                continue;
            }
            let data = &event["data"];
            match event["type"].as_str() {
                Some("todo/write") => {
                    let allow_parallel = grants
                        .todo_parallel
                        .ok_or_else(|| invalid("PTC todo/write is outside the tool grant"))?;
                    validate_todo_event(data, allow_parallel)?;
                    let todos = data["todos"].as_array().expect("validated todo list");
                    let mut matching = dispatches.values_mut().filter(|dispatch| {
                        !dispatch.settled
                            && !dispatch.changed
                            && dispatch.name == "todo_write"
                            && dispatch.arguments["todos"].as_array().is_some_and(|args| {
                                args.len() == todos.len()
                                    && args.iter().zip(todos).all(|(arg, todo)| {
                                        arg["content"].as_str().map(crate::human_commands::js_trim)
                                            == todo["content"].as_str()
                                            && arg["status"] == todo["status"]
                                    })
                            })
                    });
                    let active = matching
                        .next()
                        .ok_or_else(|| invalid("PTC todo/write has no matching active dispatch"))?;
                    if matching.next().is_some() {
                        return Err(invalid("PTC todo/write matches several active dispatches"));
                    }
                    active.changed = true;
                }
                Some(crate::present::EVENT) => {
                    let id = data["callId"]
                        .as_str()
                        .ok_or_else(|| invalid("missing PTC delivery call ID"))?;
                    let active = dispatches
                        .get_mut(id)
                        .filter(|dispatch| {
                            dispatch.name == crate::present::NAME
                                && !dispatch.settled
                                && !dispatch.changed
                                && grants.delivery_receipts.get(id) == Some(data)
                        })
                        .ok_or_else(|| {
                            invalid("PTC delivery does not match its verified file receipt")
                        })?;
                    active.changed = true;
                }
                Some("team/task") => {
                    let existing = (first + offset).min(self.events.len());
                    let staged = first + offset - existing;
                    let previous = self.events[..existing].iter().chain(&events[..staged]);
                    let active = dispatches
                        .values_mut()
                        .find(|dispatch| {
                            !dispatch.settled
                                && !dispatch.changed
                                && matches!(dispatch.name, "team_task_create" | "team_task_update")
                                && validate_team_task(
                                    previous.clone(),
                                    data,
                                    self.id(),
                                    dispatch.name,
                                    dispatch.arguments,
                                )
                                .is_ok()
                        })
                        .ok_or_else(|| {
                            invalid("PTC task mutation has no matching active dispatch")
                        })?;
                    active.changed = true;
                }
                Some("web/deepseek-search-llm-request") => {
                    if !dispatches.values().any(|dispatch| {
                        !dispatch.settled
                            && dispatch.name == "web_search"
                            && web_search_matches_query(data, dispatch.arguments)
                    }) {
                        return Err(invalid("Web audit does not match an active program search"));
                    }
                    Self::validate_web_search_audit(data)?;
                }
                // The worker acknowledges these Rust-owned events through the checkpoint cursor.
                Some("approval/asked" | "approval/decided" | "job/registered" | "job/settled")
                    if first + offset < self.events.len() => {}
                Some(kind @ ("tool/ptc-dispatch-start" | "tool/ptc-dispatch")) => {
                    if data["rootCallId"] != call.id || data["parentCallId"] != call.id {
                        return Err(invalid("PTC dispatch has an unexpected owner"));
                    }
                    let id = data["subCallId"]
                        .as_str()
                        .filter(|id| {
                            id.strip_prefix(&prefix)
                                .and_then(|number| number.parse::<u64>().ok())
                                .is_some_and(|number| number > 0)
                        })
                        .ok_or_else(|| invalid("invalid PTC subcall ID"))?;
                    let name = data["name"]
                        .as_str()
                        .filter(|name| grants.tools.contains(*name))
                        .ok_or_else(|| invalid("PTC subcall is outside the tool grant"))?;
                    let arguments = data
                        .get("arguments")
                        .ok_or_else(|| invalid("missing PTC arguments"))?;
                    if kind == "tool/ptc-dispatch-start" {
                        if dispatches
                            .insert(
                                id,
                                Dispatch {
                                    name,
                                    arguments,
                                    changed: false,
                                    settled: false,
                                },
                            )
                            .is_some()
                        {
                            return Err(invalid("duplicate PTC subcall ID"));
                        }
                    } else {
                        let dispatch = dispatches
                            .get_mut(id)
                            .filter(|dispatch| {
                                !dispatch.settled
                                    && dispatch.name == name
                                    && dispatch.arguments == arguments
                            })
                            .ok_or_else(|| invalid("PTC settlement has no matching dispatch"))?;
                        if !data["isError"].is_boolean() || !data["content"].is_array() {
                            return Err(invalid("invalid PTC settlement"));
                        }
                        if name == "todo_write" && dispatch.changed != (data["isError"] == false) {
                            return Err(invalid("PTC todo result disagrees with its checkpoint"));
                        }
                        if name == crate::present::NAME
                            && dispatch.changed != (data["isError"] == false)
                        {
                            return Err(invalid(
                                "PTC delivery result disagrees with its checkpoint",
                            ));
                        }
                        dispatch.settled = true;
                    }
                }
                _ => return Err(invalid("unexpected PTC checkpoint event")),
            }
        }
        Ok(dispatches.values().any(|dispatch| !dispatch.settled))
    }

    /// A selected Web Messages provider must durably record the request before sending it.
    pub fn record_web_search_request(&mut self, call_id: &str, data: Value) -> io::Result<()> {
        let active = self
            .events
            .iter()
            .rev()
            .find(|event| matches!(event["type"].as_str(), Some("tool/call" | "tool/result")));
        let active = active
            .filter(|event| {
                event["type"] == "tool/call"
                    && event["data"]["callId"] == call_id
                    && event["data"]["name"] == "web_search"
            })
            .ok_or_else(|| invalid("Web audit does not match the active search call"))?;
        let arguments = serde_json::from_str(
            active["data"]["arguments"]
                .as_str()
                .ok_or_else(|| invalid("Web audit is missing the search call arguments"))?,
        )?;
        if !web_search_matches_query(&data, &arguments) {
            return Err(invalid("Web audit does not match the active query"));
        }
        Self::validate_web_search_audit(&data)?;
        self.commit(vec![
            json!({"type": "web/deepseek-search-llm-request", "data": data}),
        ])?;
        self.writer.flush()?;
        Ok(())
    }

    fn validate_web_search_audit(data: &Value) -> io::Result<()> {
        let fields = |row: &Value, keys: &[&str]| {
            row.as_object().is_some_and(|map| {
                map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key))
            })
        };
        let safe_endpoint = data["endpoint"].as_str().is_some_and(|endpoint| {
            endpoint.split_once("://").is_some_and(|(scheme, rest)| {
                let host = rest.split('/').next().unwrap_or_default();
                matches!(scheme, "http" | "https")
                    && !host.is_empty()
                    && !rest.contains(['\\', '?', '#'])
                    && !host.contains('@')
            })
        });
        let body = &data["body"];
        let message_ok = matches!(body["messages"].as_array().map(Vec::as_slice), Some([row])
            if fields(row, &["role", "content"]) && row["role"] == "user"
                && matches!(row["content"].as_array().map(Vec::as_slice), Some([part])
                    if fields(part, &["type", "text"]) && part["type"] == "text"
                    && part["text"].as_str().is_some_and(|text| text.starts_with("Perform a web search for the query: "))));
        let tool_ok = matches!(body["tools"].as_array().map(Vec::as_slice), Some([row])
            if fields(row, &["type", "name", "max_uses"]) && row["type"] == "web_search_20250305"
                && row["name"] == "web_search" && row["max_uses"].as_u64().is_some_and(|n| n > 0));
        if !safe_endpoint
            || !fields(data, &["endpoint", "apiVersion", "body"])
            || data["apiVersion"].as_str().is_none_or(str::is_empty)
            || !fields(
                body,
                &["model", "max_tokens", "messages", "tools", "thinking"],
            )
            || body["model"].as_str().is_none_or(str::is_empty)
            || body["max_tokens"].as_u64().is_none_or(|n| n == 0)
            || !message_ok
            || !tool_ok
            || body["thinking"] != json!({"type":"disabled"})
        {
            return Err(invalid("invalid original Web search audit payload"));
        }
        Ok(())
    }

    fn commit_plugin_checkpoint(
        &mut self,
        start: u64,
        events: Vec<Value>,
        kind: &str,
        validate: impl FnOnce(&[Value], &Value) -> io::Result<()>,
    ) -> io::Result<u64> {
        if start != self.events.len() as u64 || events.len() > 1 {
            return Err(invalid(
                "invalid plugin checkpoint position or batch length",
            ));
        }
        if let Some(event) = events.first() {
            if event["type"] != kind {
                return Err(invalid("invalid plugin checkpoint envelope"));
            }
            validate_checkpoint_envelope(event, start)?;
            validate(&self.events, &event["data"])?;
            self.writer.append(&events)?;
            self.events.extend(events);
            self.projections.advance(&self.events)?;
        }
        self.writer.flush()?;
        Ok(self.events.len() as u64)
    }

    #[doc(hidden)]
    pub fn append_driver_events(
        &mut self,
        from: usize,
        events: Vec<Value>,
    ) -> io::Result<&[Value]> {
        if from != self.events.len()
            || events.iter().enumerate().any(|(offset, event)| {
                event["seq"] != from + offset
                    || event["time"].as_u64().is_none_or(|time| time >= (1 << 53))
                    || !event["type"].is_string()
            })
        {
            return Err(invalid(
                "shared Cordis driver sent an invalid session suffix",
            ));
        }
        self.commit(events)?;
        self.writer.flush()?;
        Ok(&self.events[from..])
    }

    pub(crate) fn commit(&mut self, drafts: Vec<Value>) -> io::Result<&[Value]> {
        #[cfg(feature = "agent-phase-timings")]
        let _timer = crate::diagnostics::Timer::start(|timings| &mut timings.session_commit);
        let from = self.events.len();
        let batch: Vec<_> = number_events(drafts, from).collect();
        let reset_closing_text = self.omit_subagent_closing_text
            && batch
                .iter()
                .any(|event| matches!(event["type"].as_str(), Some("turn/start" | "tool/call")));
        let inbox = if batch
            .iter()
            .any(|event| event["type"] == "agent/inbox/spliced")
        {
            let mut pending = self.inbox.clone();
            for event in &batch {
                pending.apply(event)?;
            }
            Some(pending)
        } else {
            None
        };
        let has_image_offloads = self.has_image_offloads
            || batch
                .iter()
                .any(|event| event["type"] == crate::image_offload::EVENT);
        crate::measure_phase!(persistence_append, self.writer.append(&batch))?;
        self.events.extend(batch);
        if reset_closing_text {
            self.omit_subagent_closing_text = false;
        }
        self.has_image_offloads = has_image_offloads;
        self.projections.advance(&self.events)?;
        if let Some(inbox) = inbox {
            self.inbox = inbox;
        }
        Ok(&self.events[from..])
    }
}

pub(crate) fn number_events(
    drafts: impl IntoIterator<Item = Value>,
    from: usize,
) -> impl Iterator<Item = Value> {
    let time = now();
    drafts
        .into_iter()
        .enumerate()
        .map(move |(offset, mut event)| {
            event["seq"] = json!(from + offset);
            if event.get("time").is_none() {
                event["time"] = json!(time);
            }
            event
        })
}

fn validate_team_task<'a>(
    prior: impl DoubleEndedIterator<Item = &'a Value>,
    data: &Value,
    team_id: &str,
    name: &str,
    arguments: &Value,
) -> io::Result<()> {
    let task = &data["task"];
    let id = task["id"].as_str().filter(|id| !id.is_empty());
    let revision = task["revision"].as_u64();
    if data.as_object().is_none_or(|obj| obj.len() != 3)
        || data["version"] != 2
        || data["teamId"] != team_id
        || id.is_none()
        || revision.is_none_or(|rev| rev == 0 || rev > 9_007_199_254_740_991)
    {
        return Err(invalid("invalid Team task checkpoint"));
    }
    let previous = prior.rev().find(|event| {
        event["type"] == "team/task"
            && event["data"]["teamId"] == team_id
            && event["data"]["task"]["id"].as_str() == id
    });
    let valid_revision = match (name, previous) {
        ("team_task_create", None) => revision == Some(1),
        ("team_task_update", Some(previous)) => {
            let previous_revision = previous["data"]["task"]["revision"].as_u64();
            arguments["task_id"].as_str() == id
                && arguments["expected_revision"].as_u64() == previous_revision
                && previous_revision.and_then(|rev| rev.checked_add(1)) == revision
        }
        _ => false,
    };
    if !valid_revision {
        return Err(invalid("unexpected Team task revision for the active tool"));
    }
    Ok(())
}

fn validate_background_workflow_event<'a>(
    event: &Value,
    earlier: impl DoubleEndedIterator<Item = &'a Value> + Clone,
    call: Option<&crate::ToolCall>,
    workflows: &BTreeMap<String, BTreeSet<String>>,
) -> io::Result<()> {
    let data = &event["data"];
    let id = data["runId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("missing background workflow run ID"))?;
    let fields = data.as_object().map_or(0, serde_json::Map::len);
    let rows = earlier.clone().filter(|row| row["data"]["runId"] == id);
    let kind = event["type"].as_str();
    let valid = if kind == Some("tool-workflow/run-start") {
        fields == 2
            && data["name"].is_string()
            && rows.clone().next().is_none()
            && call.is_some_and(|call| {
                call.name == "workflow"
                    && workflows.contains_key(&call.id)
                    && serde_json::from_str::<Value>(&call.arguments)
                        .is_ok_and(|args| args["meta"]["name"] == data["name"])
            })
    } else {
        let origin = earlier
            .rev()
            .skip_while(|row| {
                row["type"] != "tool-workflow/run-start" || row["data"]["runId"] != id
            })
            .skip(1)
            .find(|row| row["type"] == "tool/call");
        let Some(known) = origin
            .filter(|row| row["data"]["name"] == "workflow")
            .and_then(|row| row["data"]["callId"].as_str())
            .and_then(|call| workflows.get(call))
        else {
            return Err(invalid(
                "background workflow is outside an authorized tool call",
            ));
        };
        let terminal = rows
            .clone()
            .any(|row| row["type"] == "tool-workflow/run-end");
        let mut agent = rows.clone().filter(|row| row["data"]["seq"] == data["seq"]);
        !terminal
            && match kind {
                Some("tool-workflow/agent-start") => {
                    fields == 4 + usize::from(data.get("phase").is_some())
                        && data["label"].is_string()
                        && data.get("phase").is_none_or(Value::is_string)
                        && data["seq"]
                            .as_u64()
                            .is_some_and(|seq| (1..=1000).contains(&seq))
                        && agent.clone().next().is_none()
                        && data["childId"].as_str().is_some_and(|child| {
                            known.contains(child)
                                && !rows.clone().any(|row| row["data"]["childId"] == child)
                        })
                }
                Some("tool-workflow/agent-end") => {
                    fields == 3
                        && matches!(
                            data["outcome"].as_str(),
                            Some("completed" | "failed" | "cancelled")
                        )
                        && agent
                            .next_back()
                            .is_some_and(|row| row["type"] == "tool-workflow/agent-start")
                }
                Some("tool-workflow/run-end") => {
                    fields == 2
                        && matches!(
                            data["stopReason"].as_str(),
                            Some("completed" | "cancelled" | "error")
                        )
                        && (data["stopReason"] == "cancelled"
                            || rows
                                .clone()
                                .filter(|row| row["type"] == "tool-workflow/agent-start")
                                .count()
                                == rows
                                    .clone()
                                    .filter(|row| row["type"] == "tool-workflow/agent-end")
                                    .count())
                }
                _ => false,
            }
    };
    if !valid || event.as_object().is_none_or(|object| object.len() != 2) {
        return Err(invalid("invalid background workflow lifecycle event"));
    }
    Ok(())
}

fn validate_workflow_events(
    start: u64,
    events: &[Value],
    call: &crate::ToolCall,
    known_children: &std::collections::BTreeSet<String>,
) -> io::Result<()> {
    if events[0]["type"] != "tool-workflow/run-start"
        || events
            .last()
            .is_none_or(|event| event["type"] != "tool-workflow/run-end")
    {
        return Err(invalid("invalid workflow run boundaries"));
    }
    let args: Value = serde_json::from_str(&call.arguments)?;
    let run_id = events[0]["data"]["runId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("missing workflow run ID"))?;
    let mut open = std::collections::BTreeSet::new();
    let mut sequences = std::collections::BTreeSet::new();
    let mut child_ids = std::collections::BTreeSet::new();
    for (offset, event) in events.iter().enumerate() {
        validate_checkpoint_envelope(event, start + offset as u64)?;
        let data = &event["data"];
        let fields = data.as_object().map_or(0, serde_json::Map::len);
        let mut valid = data["runId"] == run_id;
        valid &= match (offset, event["type"].as_str()) {
            (0, Some("tool-workflow/run-start")) => {
                events.len() >= 2
                    && fields == 2
                    && data["name"].as_str().is_some()
                    && data["name"] == args["meta"]["name"]
            }
            (offset, Some("tool-workflow/run-end")) => {
                offset + 1 == events.len()
                    && fields == 2
                    && open.is_empty()
                    && matches!(
                        data["stopReason"].as_str(),
                        Some("completed" | "cancelled" | "error")
                    )
            }
            (_, Some("tool-workflow/agent-start")) => {
                offset + 1 < events.len()
                    && fields == 4 + usize::from(data.get("phase").is_some())
                    && data["label"].is_string()
                    && data.get("phase").is_none_or(Value::is_string)
                    && data["childId"]
                        .as_str()
                        .is_some_and(|id| known_children.contains(id) && child_ids.insert(id))
                    && data["seq"].as_u64().is_some_and(|seq| {
                        (1..=1000).contains(&seq) && sequences.insert(seq) && open.insert(seq)
                    })
            }
            (_, Some("tool-workflow/agent-end")) => {
                offset + 1 < events.len()
                    && fields == 3
                    && matches!(
                        data["outcome"].as_str(),
                        Some("completed" | "failed" | "cancelled")
                    )
                    && data["seq"].as_u64().is_some_and(|seq| open.remove(&seq))
            }
            _ => false,
        };
        if !valid {
            return Err(invalid("invalid workflow lifecycle event"));
        }
    }
    Ok(())
}

fn web_search_matches_query(audit: &Value, arguments: &Value) -> bool {
    let query = audit["body"]["messages"][0]["content"][0]["text"]
        .as_str()
        .and_then(|text| text.strip_prefix("Perform a web search for the query: "));
    query.is_some_and(|query| {
        arguments["queries"].as_array().is_some_and(|queries| {
            queries
                .iter()
                .any(|argument| argument.as_str() == Some(query))
        })
    })
}

pub(crate) fn validate_checkpoint_envelope(event: &Value, seq: u64) -> io::Result<()> {
    if event["seq"].as_u64() != Some(seq)
        || event["time"].as_u64().is_none_or(|time| time >= (1 << 53))
        || event.as_object().is_none_or(|fields| fields.len() != 4)
    {
        return Err(invalid("invalid plugin checkpoint envelope"));
    }
    Ok(())
}

pub(crate) fn surface_operation(event: &Value) -> Option<&Value> {
    let operation = event.get("surfaceOp")?;
    if event["ignorable"] == true
        && !matches!(
            event["type"].as_str(),
            Some(
                "user/message"
                    | "assistant/message"
                    | "system/message"
                    | "developer/message"
                    | "tool/result"
            )
        )
    {
        return None;
    }
    Some(operation)
}

pub(crate) fn surface_replacement(
    operation: &Value,
    locate: impl Fn(u64) -> Option<usize>,
) -> io::Result<std::ops::RangeInclusive<usize>> {
    if operation["op"] != "replace" {
        return Err(invalid("unknown conversation surface operation"));
    }
    let start = operation["startSeq"]
        .as_u64()
        .and_then(&locate)
        .ok_or_else(|| invalid("surface replacement start is not visible"))?;
    let end = operation["endSeq"]
        .as_u64()
        .and_then(locate)
        .filter(|end| *end >= start)
        .ok_or_else(|| invalid("surface replacement end is not visible"))?;
    Ok(start..=end)
}

pub(crate) fn visible_surface(events: &[Value]) -> io::Result<Vec<&Value>> {
    fold_surface(events, |_, _| Ok(()))
}

fn outside_subagent_tree() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "target is outside this resumable subagent tree",
    )
}

fn unsupported_subagent() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "stored subagent delegation scope cannot be restored",
    )
}

pub(crate) fn fold_surface<'a>(
    events: &'a [Value],
    mut on_other: impl FnMut(&Value, &[&'a Value]) -> io::Result<()>,
) -> io::Result<Vec<&'a Value>> {
    let mut nodes: Vec<&Value> = Vec::new();
    for event in events {
        let Some(operation) = surface_operation(event) else {
            on_other(event, &nodes)?;
            continue;
        };
        if operation == "append" {
            nodes.push(event);
            continue;
        }
        let span = surface_replacement(operation, |seq| {
            nodes
                .iter()
                .position(|node| node["seq"].as_u64() == Some(seq))
        })?;
        nodes.splice(span, [event]);
    }
    Ok(nodes)
}
