use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde_json::{Map, Value, json};

use crate::win_file::{expand_home, physical_directory, relative, resolve_file_path, unprefixed};
use crate::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply, invalid, new_id};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

impl SandboxMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::FullAccess => "danger-full-access",
        }
    }
}

impl FromStr for SandboxMode {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        match value {
            "read-only" => Ok(Self::ReadOnly),
            "workspace-write" => Ok(Self::WorkspaceWrite),
            "danger-full-access" => Ok(Self::FullAccess),
            _ => Err(invalid("unknown sandbox mode")),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ApprovalPolicy {
    Ask,
    Never,
}

pub struct PermissionPreset {
    pub name: String,
    pub sandbox: SandboxMode,
    pub approval: ApprovalPolicy,
}

pub struct PermissionConfig {
    pub presets: Vec<PermissionPreset>,
    pub default_preset: Option<usize>,
    pub sandbox: SandboxMode,
    pub approval: ApprovalPolicy,
    pub persist_defaults: bool,
}

impl ApprovalPolicy {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }
}

impl FromStr for ApprovalPolicy {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        match value {
            "ask" => Ok(Self::Ask),
            "never" => Ok(Self::Never),
            _ => Err(invalid("approval policy must be ask or never")),
        }
    }
}

pub struct ApprovalRequest<'a> {
    pub id: &'a str,
    pub session: &'a str,
    pub workspace: &'a Path,
    pub path: &'a Path,
    pub call: &'a ToolCall,
    pub justification: &'a str,
    pub mode: SandboxMode,
    pub command: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub enum ApprovalDecision {
    AllowOnce,
    Reject,
    Cancel,
    Unavailable,
}

impl ApprovalDecision {
    fn outcome(self) -> &'static str {
        match self {
            Self::AllowOnce => "allowed-once",
            Self::Reject => "rejected",
            Self::Cancel => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }
}

pub type ApprovalResponder<'a> =
    dyn FnMut(ApprovalRequest<'_>, &Cancellation) -> ApprovalDecision + 'a;

#[derive(Default)]
pub(crate) struct PermissionEvents {
    preset: Option<usize>,
    mode: Option<usize>,
    policy: Option<usize>,
}

impl PermissionEvents {
    pub(crate) fn fold(&mut self, kind: &str, position: usize) {
        match kind {
            "permission/preset" => self.preset = Some(position),
            "sandbox/mode" => self.mode = Some(position),
            "approval/policy" => self.policy = Some(position),
            _ => unreachable!("only permission events are folded here"),
        }
    }

    pub(crate) fn restore<'a>(&self, events: &'a [Value]) -> io::Result<Permissions<'a>> {
        let field = |position: usize, field: &str| {
            events[position]["data"][field]
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| invalid(format!("invalid recorded permission field {field}")))
        };
        Ok(Permissions {
            preset: self
                .preset
                .map(|index| field(index, "preset"))
                .transpose()?,
            mode: self
                .mode
                .map(|index| field(index, "mode")?.parse())
                .transpose()?,
            policy: self
                .policy
                .map(|index| field(index, "policy")?.parse())
                .transpose()?,
        })
    }
}

pub(crate) struct Permissions<'a> {
    pub(crate) preset: Option<&'a str>,
    pub(crate) mode: Option<SandboxMode>,
    pub(crate) policy: Option<ApprovalPolicy>,
}

impl Permissions<'_> {
    pub(crate) fn sandbox_mode(&self) -> SandboxMode {
        self.mode.unwrap_or(match self.preset {
            None | Some("workspace-write") => SandboxMode::WorkspaceWrite,
            Some("danger-full-access") => SandboxMode::FullAccess,
            Some(_) => SandboxMode::ReadOnly,
        })
    }

    pub(crate) fn update(
        &self,
        config: &PermissionConfig,
        preset: Option<&str>,
        policy: Option<ApprovalPolicy>,
        seeded: bool,
    ) -> io::Result<Vec<Value>> {
        if self.preset == Some("auto") {
            return Err(invalid(
                "restoring the auto preset requires the original DSH runner",
            ));
        }
        let mut state = Permissions {
            preset: self.preset,
            mode: self.mode,
            policy: self.policy,
        };
        let mut events = Vec::new();
        if config.persist_defaults {
            let initial = (state.preset.is_none()
                && state.mode.is_none()
                && state.policy.is_none()
                && !seeded)
                .then(|| {
                    config
                        .default_preset
                        .and_then(|index| config.presets.get(index))
                })
                .flatten();
            if let Some(preset) = initial {
                state.apply(config, preset, &mut events)?;
            } else {
                if state.preset.is_none()
                    && let Some(current) = state.current(config)
                {
                    state.select(&current.name, &mut events);
                }
                if state.mode.is_none() {
                    state.set_sandbox(config.sandbox, &mut events)?;
                }
                if state.policy.is_none() {
                    state.set_policy(config.approval, &mut events);
                }
            }
        }
        if let Some(name) = preset {
            let selected = config
                .presets
                .iter()
                .find(|entry| entry.name == name)
                .ok_or_else(|| invalid(format!("unknown permission preset {name:?}")))?;
            state.apply(config, selected, &mut events)?;
        }
        if let Some(policy) = policy {
            state.set_policy(policy, &mut events);
        }
        Ok(events)
    }

    pub(crate) fn current<'config>(
        &self,
        config: &'config PermissionConfig,
    ) -> Option<&'config PermissionPreset> {
        let matches = |preset: &&PermissionPreset| {
            preset.sandbox == self.mode.unwrap_or(config.sandbox)
                && preset.approval == self.policy.unwrap_or(config.approval)
        };
        self.preset
            .and_then(|name| {
                config
                    .presets
                    .iter()
                    .find(|preset| preset.name == name)
                    .filter(matches)
            })
            .or_else(|| config.presets.iter().find(matches))
    }
}

impl<'a> Permissions<'a> {
    fn apply(
        &mut self,
        config: &PermissionConfig,
        preset: &'a PermissionPreset,
        events: &mut Vec<Value>,
    ) -> io::Result<()> {
        if self.preset.is_none()
            || self
                .current(config)
                .is_none_or(|current| current.name != preset.name)
        {
            self.select(&preset.name, events);
        }
        self.set_sandbox(preset.sandbox, events)?;
        self.set_policy(preset.approval, events);
        Ok(())
    }

    fn select(&mut self, name: &'a str, events: &mut Vec<Value>) {
        self.preset = Some(name);
        events.push(json!({"type": "permission/preset", "data": {"preset": name}}));
    }

    fn set_sandbox(&mut self, mode: SandboxMode, events: &mut Vec<Value>) -> io::Result<()> {
        if self.mode != Some(mode) {
            self.mode = Some(mode);
            events.push(json!({"type": "sandbox/mode", "data": {"mode": mode.name()}}));
        }
        Ok(())
    }

    fn set_policy(&mut self, policy: ApprovalPolicy, events: &mut Vec<Value>) {
        if self.policy != Some(policy) {
            self.policy = Some(policy);
            events.push(json!({"type": "approval/policy", "data": {"policy": policy.name()}}));
        }
    }
}

pub fn add_file_approval_fields(definition: &mut ToolDefinition) -> io::Result<()> {
    let properties = definition
        .input_schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| invalid("file mutation schema requires a properties object"))?;
    properties.insert("sandbox_permissions".to_owned(), json!({
        "type": "string", "enum": ["workspace-write", "danger-full-access"],
        "description": "Request a wider sandbox mode for this file operation. The request requires approval."
    }));
    properties.insert("justification".to_owned(), json!({
        "type": "string", "description": "Required with sandbox_permissions. Explain why this file operation needs wider access."
    }));
    Ok(())
}

pub(crate) enum FileAdmission {
    Unchanged,
    UseArguments(String),
    Denied(ToolReply),
}

pub(crate) fn admit_file(
    session: &mut Session,
    call: &ToolCall,
    cancellation: &Cancellation,
    responder: Option<&mut ApprovalResponder<'_>>,
    writable_roots: &[PathBuf],
) -> io::Result<FileAdmission> {
    let permissions = session.permissions()?;
    let mode = permissions.sandbox_mode();
    let policy = permissions.policy.unwrap_or(ApprovalPolicy::Ask);
    let mut arguments = serde_json::from_str::<Value>(&call.arguments).unwrap_or(Value::Null);
    let Some(arguments) = arguments.as_object_mut() else {
        return Ok(standing_access(mode, FileAdmission::Unchanged));
    };
    let target = arguments.remove("sandbox_permissions");
    let justification = arguments.remove("justification");
    if target.is_none() && justification.is_none() {
        return Ok(standing_access(mode, FileAdmission::Unchanged));
    }
    let target = match target {
        None => {
            if justification
                .as_ref()
                .and_then(Value::as_str)
                .is_some_and(|text| text.trim().is_empty())
            {
                return Ok(standing_access(
                    mode,
                    FileAdmission::UseArguments(serde_json::to_string(arguments)?),
                ));
            }
            return Ok(invalid_escalation(
                "justification requires sandbox_permissions",
            ));
        }
        Some(value) => match value
            .as_str()
            .and_then(|text| text.parse::<SandboxMode>().ok())
        {
            Some(target) => target,
            None => return Ok(invalid_escalation("invalid sandbox_permissions mode")),
        },
    };
    if target == mode {
        return Ok(standing_access(
            mode,
            FileAdmission::UseArguments(serde_json::to_string(arguments)?),
        ));
    }
    let Some(reason) = justification
        .as_ref()
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
    else {
        return Ok(invalid_escalation(
            "sandbox_permissions requires a nonempty justification",
        ));
    };
    if target < mode {
        return Ok(invalid_escalation(
            "requested sandbox mode must be wider than the current mode",
        ));
    }
    settle_escalation(
        session,
        call,
        cancellation,
        Escalation {
            target,
            policy,
            justification: reason,
        },
        responder,
        arguments,
        writable_roots,
    )
}

fn standing_access(mode: SandboxMode, allowed: FileAdmission) -> FileAdmission {
    if mode == SandboxMode::ReadOnly {
        FileAdmission::Denied(ToolReply::failure(
            "Error: [sandbox: file access denied under read-only mode]".to_owned(),
            "FsError",
            "FS_SANDBOX_DENIED",
        ))
    } else {
        allowed
    }
}

fn invalid_escalation(reason: &str) -> FileAdmission {
    FileAdmission::Denied(ToolReply::failure(
        format!("Error: {reason}"),
        "SandboxEscalationError",
        "SANDBOX_ESCALATION_INVALID_ARGUMENT",
    ))
}

struct Escalation<'a> {
    target: SandboxMode,
    policy: ApprovalPolicy,
    justification: &'a str,
}

/// A single admitted operation. Only the approval path can mint it.
pub struct ApprovedProfileCall<'a> {
    pub(crate) call: &'a ToolCall,
    pub(crate) profile: &'a Path,
    pub(crate) arguments: Value,
    pub(crate) mode: SandboxMode,
}

pub(crate) fn admit_profile_management<'a>(
    session: &mut Session,
    call: &'a ToolCall,
    profile: &'a Path,
    cancellation: &Cancellation,
    responder: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<Result<ApprovedProfileCall<'a>, ToolReply>> {
    let permissions = session.permissions()?;
    let arguments: Value = serde_json::from_str(&call.arguments)?;
    if !arguments.is_object() {
        return Err(invalid("profile management expects a JSON object"));
    }
    let target = SandboxMode::FullAccess;
    let mode = permissions.sandbox_mode();
    let policy = permissions.policy.unwrap_or(ApprovalPolicy::Ask);
    if mode == SandboxMode::FullAccess && policy == ApprovalPolicy::Never {
        return Ok(Ok(ApprovedProfileCall {
            call,
            profile,
            arguments,
            mode: target,
        }));
    }
    let justification = format!(
        "{} {arguments}. This operation can change the profile for all its sessions. Installed Host code runs outside the workspace sandbox.",
        call.name
    );
    let decision = request_escalation(
        session,
        call,
        cancellation,
        Escalation {
            target,
            policy,
            justification: &justification,
        },
        responder,
        Some((profile, None)),
    )?;
    Ok(
        match escalation_denial(
            decision,
            target,
            "profile management operation",
            cancellation,
        ) {
            Some(reply) => Err(reply),
            None => Ok(ApprovedProfileCall {
                call,
                profile,
                arguments,
                mode: target,
            }),
        },
    )
}

pub(crate) enum ShellAdmission {
    Allowed {
        mode: SandboxMode,
        arguments: Option<String>,
    },
    Denied(ToolReply),
}

pub(crate) fn admit_shell(
    session: &mut Session,
    call: &ToolCall,
    cancellation: &Cancellation,
    responder: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<ShellAdmission> {
    let permissions = session.permissions()?;
    let mode = permissions.sandbox_mode();
    let policy = permissions.policy.unwrap_or(ApprovalPolicy::Ask);
    let mut input = serde_json::from_str::<Value>(&call.arguments)?;
    let Some(arguments) = input.as_object_mut() else {
        return Ok(ShellAdmission::Allowed {
            mode,
            arguments: None,
        });
    };
    let target = arguments.remove("sandbox_permissions");
    let justification = arguments.remove("justification");
    if target.is_none() && justification.is_none() {
        return Ok(ShellAdmission::Allowed {
            mode,
            arguments: None,
        });
    }
    let deny = |reason: &str| {
        Ok(ShellAdmission::Denied(ToolReply::failure(
            format!("Error: {reason}"),
            "SandboxEscalationError",
            "SANDBOX_ESCALATION_INVALID_ARGUMENT",
        )))
    };
    let Some(requested) = target.as_ref().and_then(Value::as_str).and_then(|target| {
        target
            .parse::<SandboxMode>()
            .ok()
            .filter(|mode| *mode != SandboxMode::ReadOnly)
    }) else {
        return deny("invalid or missing sandbox_permissions");
    };
    let Some(reason) = justification
        .as_ref()
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
    else {
        return deny("sandbox_permissions requires a nonempty justification");
    };
    if requested == mode {
        return Ok(ShellAdmission::Allowed {
            mode,
            arguments: Some(serde_json::to_string(arguments)?),
        });
    }
    if requested < mode {
        return deny("requested sandbox mode must be wider than the current mode");
    }
    let Some(command) = arguments
        .get("command")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
    else {
        return deny("shell approval requires a nonempty command");
    };
    let valid_description = arguments
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty());
    let valid_timeout = arguments
        .get("timeoutMs")
        .is_none_or(|value| value.as_f64().is_some_and(|timeout| timeout > 0.0));
    if !valid_description
        || !valid_timeout
        || arguments.contains_key("run_in_background") && arguments["run_in_background"] != false
    {
        return deny("shell approval requires valid foreground tool arguments");
    }
    let workspace = session.workspace().canonicalize()?;
    let current = session
        .recorded_working_directory()?
        .and_then(|path| path.canonicalize().ok())
        .filter(|directory| {
            relative::relative(&workspace, directory).is_some() && directory.is_dir()
        })
        .unwrap_or(workspace);
    let path = match arguments.get("workdir") {
        None => current,
        Some(value) => {
            let Some(path) = value.as_str().filter(|path| !path.contains('\0')) else {
                return deny("invalid shell working directory");
            };
            resolve_file_path(&current, Path::new(path))?.canonicalize()?
        }
    };
    if !path.is_dir() {
        return deny("shell working directory is not a directory");
    }
    let path = unprefixed(&path)?;
    let escalation = Escalation {
        target: requested,
        policy,
        justification: reason,
    };
    let decision = request_escalation(
        session,
        call,
        cancellation,
        escalation,
        responder,
        Some((&path, Some(command))),
    )?;
    if let Some(reply) = escalation_denial(decision, requested, "command", cancellation) {
        return Ok(ShellAdmission::Denied(reply));
    }
    if !path.is_dir() || unprefixed(&path.canonicalize()?)? != path {
        return deny("approved shell working directory changed before dispatch");
    }
    arguments.insert("workdir".to_owned(), json!(path));
    Ok(ShellAdmission::Allowed {
        mode: requested,
        arguments: Some(serde_json::to_string(arguments)?),
    })
}

fn settle_escalation(
    session: &mut Session,
    call: &ToolCall,
    cancellation: &Cancellation,
    escalation: Escalation<'_>,
    responder: Option<&mut ApprovalResponder<'_>>,
    arguments: &mut Map<String, Value>,
    writable_roots: &[PathBuf],
) -> io::Result<FileAdmission> {
    let bound_path = if matches!(escalation.policy, ApprovalPolicy::Ask)
        && escalation.target == SandboxMode::WorkspaceWrite
        && responder.is_some()
        && !cancellation.is_cancelled()
    {
        match bind_target(session, arguments, writable_roots) {
            Ok(path) => Some(path),
            Err(error) => {
                return Ok(FileAdmission::Denied(ToolReply::failure(
                    format!("Error: {error}"),
                    "FsError",
                    "FS_SANDBOX_DENIED",
                )));
            }
        }
    } else {
        None
    };
    let target = escalation.target;
    let decision = request_escalation(
        session,
        call,
        cancellation,
        escalation,
        responder,
        bound_path.as_deref().map(|path| (path, None)),
    )?;
    if let Some(reply) = escalation_denial(decision, target, "operation", cancellation) {
        return Ok(FileAdmission::Denied(reply));
    }
    // Use exactly the path shown to the responder even if the current
    // directory disappears and the file backend falls back to the root.
    let path = bound_path
        .as_deref()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid("approved file path must be Unicode"))?;
    arguments.insert("file_path".to_owned(), json!(path));
    Ok(FileAdmission::UseArguments(serde_json::to_string(
        arguments,
    )?))
}

fn request_escalation(
    session: &mut Session,
    call: &ToolCall,
    cancellation: &Cancellation,
    escalation: Escalation<'_>,
    responder: Option<&mut ApprovalResponder<'_>>,
    bound: Option<(&Path, Option<&str>)>,
) -> io::Result<ApprovalDecision> {
    let id = new_id()?;
    let mode = escalation.target;
    let justification = escalation.justification;
    session.commit(vec![json!({"type": "approval/asked", "data": {
        "id": id, "toolName": call.name, "callId": call.id,
        "reason": format!("escalate sandbox to {}: {justification}", mode.name())
    }})])?;
    let decision = if cancellation.is_cancelled() {
        ApprovalDecision::Cancel
    } else if escalation.policy == ApprovalPolicy::Never {
        ApprovalDecision::Reject
    } else if let (Some(respond), Some((path, command))) = (responder, bound) {
        let decision = respond(
            ApprovalRequest {
                id: &id,
                session: session.id(),
                workspace: session.workspace(),
                path,
                call,
                justification,
                mode,
                command,
            },
            cancellation,
        );
        if cancellation.is_cancelled() {
            ApprovalDecision::Cancel
        } else {
            decision
        }
    } else {
        ApprovalDecision::Unavailable
    };
    session.commit(vec![
        json!({"type": "approval/decided", "data": {"id": id, "outcome": decision.outcome()}}),
    ])?;
    Ok(decision)
}

fn escalation_denial(
    decision: ApprovalDecision,
    target: SandboxMode,
    subject: &str,
    cancellation: &Cancellation,
) -> Option<ToolReply> {
    let target = target.name();
    let (code, reason) = match decision {
        ApprovalDecision::AllowOnce => return None,
        ApprovalDecision::Cancel if cancellation.is_cancelled() => {
            return Some(ToolReply::failure(
                "Error: The turn was aborted while waiting for approval.".into(),
                "AbortError",
                "ABORTED",
            ));
        }
        ApprovalDecision::Cancel => (
            "SANDBOX_ESCALATION_CANCELLED",
            format!("approval for escalating to \"{target}\" was cancelled"),
        ),
        ApprovalDecision::Reject => (
            "SANDBOX_ESCALATION_REJECTED",
            format!(
                "sandbox escalation to \"{target}\" was rejected; the {subject} remains denied"
            ),
        ),
        ApprovalDecision::Unavailable => (
            "SANDBOX_ESCALATION_UNAVAILABLE",
            format!(
                "sandbox escalation to \"{target}\" requires approval, but no approval channel is available"
            ),
        ),
    };
    Some(ToolReply::failure(
        format!("Error: {reason}"),
        "SandboxEscalationError",
        code,
    ))
}

fn bind_target(
    session: &Session,
    arguments: &Map<String, Value>,
    writable_roots: &[PathBuf],
) -> io::Result<PathBuf> {
    let path = arguments
        .get("file_path")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| invalid("an approval request requires a nonempty file_path"))?;
    let workspace = unprefixed(&session.workspace().canonicalize()?)?;
    let cwd = session
        .recorded_working_directory()?
        .unwrap_or(&workspace)
        .canonicalize()?;
    let resolved = resolve_file_path(&cwd, &expand_home(path))?;
    let inside = |root: &Path| {
        relative::relative(root, &resolved).is_some_and(|relative| !relative.as_os_str().is_empty())
    };
    if inside(&workspace) {
        return Ok(resolved);
    }
    for root in writable_roots {
        let root = unprefixed(&physical_directory(root)?)?;
        if inside(&root) {
            return Ok(resolved);
        }
    }
    Err(invalid(if writable_roots.is_empty() {
        "file target is outside the session workspace"
    } else {
        "file target is outside the authorized writable directories"
    }))
}

#[test]
fn approval_cancellation_distinguishes_an_aborted_turn() {
    let cancellation = Cancellation::default();
    let error = |decision| {
        escalation_denial(
            decision,
            SandboxMode::WorkspaceWrite,
            "operation",
            &cancellation,
        )
        .unwrap()
        .error
        .unwrap()
    };
    let cancelled = error(ApprovalDecision::Cancel);
    assert_eq!(cancelled.name, "SandboxEscalationError");
    assert_eq!(cancelled.code, "SANDBOX_ESCALATION_CANCELLED");
    cancellation.cancel();
    let aborted = error(ApprovalDecision::Cancel);
    assert_eq!(aborted.name, "AbortError");
    assert_eq!(aborted.code, "ABORTED");
    assert_eq!(
        error(ApprovalDecision::Reject).code,
        "SANDBOX_ESCALATION_REJECTED"
    );
}

#[test]
fn full_access_preset_and_admissions_work_natively() -> io::Result<()> {
    let config = PermissionConfig {
        presets: vec![
            PermissionPreset {
                name: "read-only".into(),
                sandbox: SandboxMode::ReadOnly,
                approval: ApprovalPolicy::Ask,
            },
            PermissionPreset {
                name: "workspace-write".into(),
                sandbox: SandboxMode::WorkspaceWrite,
                approval: ApprovalPolicy::Ask,
            },
            PermissionPreset {
                name: "danger-full-access".into(),
                sandbox: SandboxMode::FullAccess,
                approval: ApprovalPolicy::Never,
            },
        ],
        default_preset: Some(1),
        sandbox: SandboxMode::WorkspaceWrite,
        approval: ApprovalPolicy::Ask,
        persist_defaults: false,
    };
    let empty = Permissions {
        preset: None,
        mode: None,
        policy: None,
    };
    let events = empty.update(&config, Some("danger-full-access"), None, false)?;
    assert!(events.iter().any(|event| {
        event["type"] == "permission/preset" && event["data"]["preset"] == "danger-full-access"
    }));
    assert!(events.iter().any(|event| {
        event["type"] == "sandbox/mode" && event["data"]["mode"] == "danger-full-access"
    }));
    assert!(
        events.iter().any(|event| {
            event["type"] == "approval/policy" && event["data"]["policy"] == "never"
        })
    );
    assert!(matches!(
        Permissions {
            preset: Some("danger-full-access"),
            mode: None,
            policy: None,
        }
        .sandbox_mode(),
        SandboxMode::FullAccess
    ));

    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    let storage = root.path().join("sessions");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace)?;
    std::fs::create_dir_all(&storage)?;
    std::fs::create_dir_all(&profile)?;
    let store = crate::PersistenceBackend::Rust(dshr_session_log::SessionPersistence::new(
        &storage,
        dshr_session_log::Encoding::Zstandard,
    )?);
    let mut session = Session::open(crate::SessionLocation::new(
        store,
        &workspace,
        "full-access-test".into(),
        true,
    )?)?;
    session.commit(events)?;
    assert!(matches!(session.sandbox_mode()?, SandboxMode::FullAccess));

    let cancel = Cancellation::default();
    let shell_call = ToolCall {
        id: "call-shell".into(),
        name: "pwsh".into(),
        arguments: r#"{"command":"Write-Output ok","description":"test"}"#.into(),
    };
    assert!(matches!(
        admit_shell(&mut session, &shell_call, &cancel, None)?,
        ShellAdmission::Allowed {
            mode: SandboxMode::FullAccess,
            arguments: None,
        }
    ));
    let profile_call = ToolCall {
        id: "call-profile".into(),
        name: "plugin_list".into(),
        arguments: "{}".into(),
    };
    assert!(
        admit_profile_management(&mut session, &profile_call, &profile, &cancel, None)?.is_ok()
    );
    Ok(())
}
