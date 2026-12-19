use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use dshr_session_log::{Encoding, SessionLog, SessionPersistence, SessionSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model_cli::{last_used_selection, recorded_selection};
use crate::permission::Permissions;
use crate::session::visible_surface;
use crate::{
    ApprovalPolicy, DeepSeekModel, PermissionConfig, PersistenceBackend, ReasoningEffort,
    SandboxMode, Session, SessionLocation, SessionProjections, invalid, new_id, permission_cli,
};

#[derive(Clone)]
pub struct InteractiveSessions {
    store: SessionPersistence,
}

pub struct SessionEntry {
    pub id: String,
    pub workspace: PathBuf,
    pub created_at: u64,
}

#[derive(Clone)]
pub struct SessionReferenceEntry {
    pub id: String,
    pub cwd: Option<PathBuf>,
    pub title: String,
    pub display_title: String,
    pub parent: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
}

pub enum SessionFork {
    Created(String),
    Unavailable,
    MigrationRequired,
}

pub struct CompatibilitySnapshot {
    pub logs: Vec<std::sync::Arc<SessionLog>>,
    pub event_count: usize,
    pub subagent_catalogs: HashMap<String, Vec<Value>>,
    pub subagents: HashMap<String, CompatibilityChildCursor>,
}

pub struct CompatibilityChildCursor {
    pub next: usize,
    pub revision: String,
}

pub struct SessionHistory {
    pub working_directory: Option<PathBuf>,
    pub title: Option<SessionTitle>,
    pub goal: Option<Value>,
    pub todos: Vec<crate::SessionTodo>,
    pub continued_questions: Vec<crate::QuestionRequest>,
    pub plan: crate::PlanStatus,
    pub agent_preset: Option<String>,
    pub agent_preset_locked: bool,
    pub through_seq: Option<u64>,
    pub stats: crate::SessionStats,
    pub turn_outline: crate::TurnOutline,
    pub surface: Vec<Value>,
    pub shadowed_transcript: Vec<Value>,
    pub skill_names_by_message: HashMap<u64, Vec<String>>,
    pub tool_calls: Vec<Value>,
    pub tool_subcalls: Vec<SessionToolSubcall>,
    pub subagent_catalog: Vec<Value>,
    pub team_events: Vec<Value>,
    pub goal_command_runs: Vec<Value>,
    pub command_results: Vec<Value>,
    pub model_activity: Vec<Value>,
    pub workflow_events: Vec<Value>,
    pub permission: SessionPermission,
    pub inherits_default_permission: bool,
    pub model: Option<SessionModel>,
    pub queued_turns: Vec<Value>,
    pub queued_steps: Vec<Value>,
    pub retryable_failure: Option<u64>,
    pub job_notices: HashMap<u64, crate::JobNoticeEvidence>,
}

/// Associates committed skill injections with the human messages in their input batch.
#[derive(Default)]
pub struct SkillInputBatch(Vec<u64>);

impl SkillInputBatch {
    pub fn observe<'a, 'b>(&'a mut self, event: &'b Value) -> Option<(&'a [u64], &'b str)> {
        match event["type"].as_str()? {
            "user/message" if event["surfaceOp"] == "append" => {
                let source = &event["data"]["source"];
                match source["kind"].as_str()? {
                    "user" => self.0.push(event["seq"].as_u64()?),
                    "skill-invocation" if !self.0.is_empty() => {
                        let name = source["name"].as_str().filter(|name| !name.is_empty())?;
                        return Some((&self.0, name));
                    }
                    _ => (),
                }
            }
            "turn/start" | "turn/end" | "step/end" | "assistant/message" | "assistant/attempt"
            | "tool/call" | "tool/result" | "command/run" | "llm/retry" => self.0.clear(),
            _ => (),
        }
        None
    }
}

fn skill_names_by_message(events: &[Value]) -> HashMap<u64, Vec<String>> {
    let mut batch = SkillInputBatch::default();
    let mut result = HashMap::<u64, Vec<String>>::new();
    for event in events {
        if let Some((messages, name)) = batch.observe(event) {
            for &seq in messages {
                let names = result.entry(seq).or_default();
                if !names.iter().any(|recorded| recorded == name) {
                    names.push(name.to_owned());
                }
            }
        }
    }
    result
}

#[cfg(test)]
#[test]
fn skill_names_follow_only_human_inputs_in_their_batch() {
    let message = |seq, source| json!({"seq":seq, "type":"user/message", "surfaceOp":"append", "data":{"source":source}});
    let skill = |seq, name| message(seq, json!({"kind":"skill-invocation", "name":name}));
    let events = [
        skill(0, "orphan"),
        message(1, json!({"kind":"user"})),
        message(2, json!({"kind":"user"})),
        message(3, json!({"kind":"skill-catalog"})),
        skill(4, "guide"),
        skill(5, "guide"),
        json!({"seq":6, "type":"assistant/message"}),
        skill(7, "after-answer"),
        json!({"seq":8, "type":"step/end"}),
        message(9, json!({"kind":"user"})),
        skill(10, "other"),
        json!({"seq":11, "type":"turn/end"}),
        skill(12, "next-turn"),
    ];
    assert_eq!(
        skill_names_by_message(&events),
        HashMap::from([
            (1, vec!["guide".to_owned()]),
            (2, vec!["guide".to_owned()]),
            (9, vec!["other".to_owned()]),
        ])
    );
}

pub struct SessionToolSubcall {
    pub root_dispatch_seq: u64,
    pub event: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SessionTitle {
    pub title: String,
    pub seq: u64,
}

impl SessionTitle {
    pub fn from_event(event: &Value) -> Option<Self> {
        if event["type"] != "session/title" {
            return None;
        }
        Some(Self {
            title: event["data"]["title"].as_str()?.to_owned(),
            seq: event["seq"].as_u64()?,
        })
    }

    fn recorded(events: &[Value]) -> Option<Self> {
        Self::from_event(
            events
                .iter()
                .rfind(|event| event["type"] == "session/title")?,
        )
    }
}

#[derive(Clone)]
pub struct SessionPermission {
    pub current_value: String,
    pub sandbox: SandboxMode,
    pub approval: ApprovalPolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InteractivePermissionPreset {
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

impl InteractivePermissionPreset {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::FullAccess => "danger-full-access",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionModel {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl SessionModel {
    pub fn checked(self) -> io::Result<Self> {
        if self.provider == DeepSeekModel::PROVIDER {
            let effort = self
                .reasoning_effort
                .as_deref()
                .map(ReasoningEffort::parse)
                .transpose()?;
            return Self::native(&self.model, effort);
        }
        let valid = |value: &str| {
            !value.trim().is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
        };
        if valid(&self.provider)
            && valid(&self.model)
            && self.reasoning_effort.as_deref().is_none_or(valid)
        {
            Ok(self)
        } else {
            Err(invalid("invalid model selection"))
        }
    }

    pub fn native(model: &str, effort: Option<ReasoningEffort>) -> io::Result<Self> {
        if !DeepSeekModel::BUILTIN_MODELS
            .iter()
            .any(|(id, _)| *id == model)
        {
            return Err(invalid("unknown native model"));
        }
        Ok(Self {
            provider: DeepSeekModel::PROVIDER.to_owned(),
            model: model.to_owned(),
            reasoning_effort: effort.map(|value| value.name().to_owned()),
        })
    }

    pub fn native_default() -> Self {
        Self {
            provider: DeepSeekModel::PROVIDER.to_owned(),
            model: DeepSeekModel::DEFAULT_MODEL.to_owned(),
            reasoning_effort: None,
        }
    }

    pub fn recorded(events: &[Value]) -> Option<Self> {
        recorded_selection(events).and_then(Self::from_fields)
    }

    fn from_fields([provider, model, effort]: [Option<&str>; 3]) -> Option<Self> {
        Some(Self {
            provider: provider?.to_owned(),
            model: model?.to_owned(),
            reasoning_effort: effort.map(str::to_owned),
        })
    }
}

pub struct ModelSelectionOutcome {
    pub selected: SessionModel,
    pub last_used: Option<SessionModel>,
    pub selection_seq: Option<u64>,
}

pub struct PermissionCommandOutcome {
    pub command_id: String,
    pub permission: SessionPermission,
    pub through_seq: u64,
    pub permission_seq: Option<u64>,
}

impl InteractiveSessions {
    pub fn open(data_dir: &Path) -> io::Result<Self> {
        Ok(Self {
            store: SessionPersistence::new(data_dir, Encoding::Zstandard)?,
        })
    }

    /// Read the persisted headers of ordinary sessions, newest first.
    pub fn list(&self) -> io::Result<Vec<SessionEntry>> {
        let mut sessions = self
            .store
            .list()?
            .into_iter()
            .filter(|entry| entry.header["origin"] != "subagent")
            .filter_map(|entry| {
                let header = &entry.header;
                Some(SessionEntry {
                    id: header["id"].as_str()?.to_owned(),
                    workspace: PathBuf::from(header["cwd"].as_str()?),
                    created_at: header["createdAt"].as_u64()?,
                })
            })
            .collect::<Vec<_>>();
        sessions.sort_unstable_by(|a, b| {
            Reverse(a.created_at)
                .cmp(&Reverse(b.created_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(sessions)
    }

    /// The local reference catalog includes saved child sessions as well as root conversations.
    pub fn reference_catalog(
        &self,
        titles: &HashMap<String, SessionTitle>,
    ) -> io::Result<Vec<SessionReferenceEntry>> {
        Ok(self
            .store
            .list()?
            .into_iter()
            .filter_map(|entry| {
                let header = &entry.header;
                let id = header["id"].as_str()?;
                let created_at = header["createdAt"].as_u64()?;
                let parent = (header["origin"] == "subagent")
                    .then(|| header["parentSession"].as_str())
                    .flatten()
                    .map(str::to_owned);
                let known = titles.get(id);
                let log = if known.is_none() || parent.is_some() {
                    self.store.read(id, None).ok()
                } else {
                    None
                };
                let title = known
                    .cloned()
                    .or_else(|| {
                        log.as_ref()
                            .and_then(|log| SessionTitle::recorded(log.events()))
                    })
                    .map_or_else(|| id.to_owned(), |title| title.title);
                let display_title = log
                    .as_ref()
                    .zip(parent.as_ref())
                    .and_then(|(log, _)| {
                        let inherited = log.inherited_event_count().ok()?;
                        log.events()
                            .get(inherited..)?
                            .iter()
                            .rev()
                            .find(|event| event["type"] == "subagent/descriptor")
                            .filter(|event| event["data"]["version"] == 3)?["data"]["label"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| title.clone());
                let updated_at = log
                    .as_ref()
                    .and_then(|log| {
                        log.events().iter().rev().find_map(|event| {
                            (event["type"] == "user/message"
                                && event["data"]["source"]["kind"] == "user")
                                .then(|| event["time"].as_u64())
                                .flatten()
                        })
                    })
                    .unwrap_or(created_at)
                    .max(created_at);
                Some(SessionReferenceEntry {
                    id: id.to_owned(),
                    cwd: header["cwd"].as_str().map(PathBuf::from),
                    title,
                    display_title,
                    parent,
                    created_at,
                    updated_at,
                })
            })
            .collect())
    }

    /// Read the committed checkpoint and summary belonging to a manual compact result.
    pub fn compaction_command_events(
        &self,
        workspace: &Path,
        id: &str,
        result: &Value,
    ) -> io::Result<Vec<Value>> {
        let log = self.location(workspace, id)?.read()?;
        Ok(compaction_command_events(log.events(), result))
    }

    /// Observe messages, permissions, preset, and model route at one committed cut.
    pub fn history(&self, workspace: &Path, id: &str) -> io::Result<SessionHistory> {
        let log = self.location(workspace, id)?.read()?;
        Self::project_history(id, &log)
    }

    /// Only a descendant of the selected root may be opened by a session client.
    /// Resolve the edge from durable headers, never from a catalog label or UI-provided mode.
    pub fn subagent_history(
        &self,
        workspace: &Path,
        root: &str,
        parent: &str,
        child: &str,
    ) -> io::Result<(SessionHistory, Value)> {
        let denied = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a child of the selected session",
            )
        };
        let entry = self
            .compatibility_children(workspace, root)?
            .into_iter()
            .find(|entry| entry.header["id"] == child && entry.header["parentSession"] == parent)
            .ok_or_else(denied)?;
        let log = self
            .compatibility_child_log(workspace, &entry.header)?
            .ok_or_else(denied)?;
        let hint = child_catalog_hint(&log)?;
        Ok((Self::project_history(child, &log)?, hint))
    }

    fn project_history(id: &str, log: &SessionLog) -> io::Result<SessionHistory> {
        let events = log.events();
        let projections = SessionProjections::restore(events);
        projections.snapshot(log.header(), events)?;
        let config = permission_cli::config(None)?;
        let permission = projections.permissions(events)?;
        let (tool_calls, tool_subcalls) = tool_history(events);
        let surface = visible_surface(events)?;
        let (inbox, job_notices) = crate::inbox::Inbox::restore_with_job_notices(events)?;
        let (goal_command_runs, command_results) = command_history(events);
        Ok(SessionHistory {
            working_directory: projections.recorded_directory(events)?.map(Path::to_owned),
            title: SessionTitle::recorded(events),
            goal: crate::goals::interactive::view(events, &crate::GoalActivation::default())
                .ok()
                .flatten(),
            todos: projections.todo_list(events)?.unwrap_or_default(),
            continued_questions: crate::interactive_questions::continued_questions(
                log.header(),
                events,
            ),
            plan: crate::PlanStatus {
                active: projections.plan_mode_status().0,
                pending: projections.plan_requested().is_some(),
            },
            agent_preset: recorded_agent_preset(log.header(), events).map(str::to_owned),
            agent_preset_locked: agent_preset_locked(log.header(), events),
            through_seq: events.last().and_then(|event| event["seq"].as_u64()),
            stats: crate::SessionStats::restore(events),
            turn_outline: crate::TurnOutline::restore(events),
            shadowed_transcript: shadowed_transcript(events, &surface),
            skill_names_by_message: skill_names_by_message(events),
            surface: surface.into_iter().cloned().collect(),
            tool_calls,
            tool_subcalls,
            subagent_catalog: events[log.inherited_event_count()?..]
                .iter()
                .filter(|event| event["type"] == "subagent/catalog")
                .map(|event| event["data"].clone())
                .collect(),
            team_events: events[log.inherited_event_count()?..]
                .iter()
                .filter(|event| {
                    event["type"] == "team/mode"
                        || event["type"] == "team/task" && event["data"]["teamId"] == id
                })
                .cloned()
                .collect(),
            goal_command_runs,
            command_results,
            model_activity: model_activity(events, id),
            workflow_events: events
                .iter()
                .filter(|event| {
                    event["type"]
                        .as_str()
                        .is_some_and(|kind| kind.starts_with("tool-workflow/"))
                })
                .cloned()
                .collect(),
            permission: permission_value(&permission, &config),
            inherits_default_permission: inherits_default_permission(
                log.header(),
                events,
                &projections,
                &permission,
            ),
            model: SessionModel::recorded(events),
            queued_turns: inbox.queued_turns().to_vec(),
            queued_steps: inbox.queued_steps().to_vec(),
            retryable_failure: crate::continuation::eligible_failure(log.header(), events, &inbox),
            job_notices,
        })
    }

    pub fn answer_question(
        &self,
        workspace: &Path,
        id: &str,
        call_id: &str,
        answers: Vec<crate::QuestionAnswer>,
    ) -> io::Result<bool> {
        let location = self.location(workspace, id)?;
        match location.read() {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
        let mut session = crate::Session::open(location)?;
        session.answer_continued_question(call_id, answers, true)
    }

    pub fn continued_questions(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<Vec<crate::QuestionRequest>> {
        let log = self.location(workspace, id)?.read()?;
        Ok(crate::interactive_questions::continued_questions(
            log.header(),
            log.events(),
        ))
    }

    pub fn title(&self, workspace: &Path, id: &str) -> io::Result<Option<SessionTitle>> {
        let log = self.location(workspace, id)?.read()?;
        Ok(SessionTitle::recorded(log.events()))
    }

    pub fn is_agent_preset_locked(&self, workspace: &Path, id: &str) -> io::Result<bool> {
        let log = self.committed_log(workspace, id)?;
        Ok(agent_preset_locked(log.header(), log.events()))
    }

    /// Make a native blank session available to the original client by ID.
    pub fn save_draft(&self, workspace: &Path, id: &str) -> io::Result<()> {
        let location = self.location(workspace, id)?;
        match location.read() {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Session::open(location)?.flush()
            }
            Err(error) => Err(error),
        }
    }

    /// Append the v4 selection under the same writer lease that admits a turn.
    pub fn set_agent_preset(
        &self,
        workspace: &Path,
        id: &str,
        preset: &str,
        existing: bool,
    ) -> io::Result<Option<Value>> {
        let location = self.location(workspace, id)?;
        let mut session = if existing {
            Session::open_existing(location)?
        } else {
            Session::open(location)?
        };
        commit_agent_preset(&mut session, preset)
    }

    /// Save the Team selection in the same root log used by Desktop turns.
    pub fn set_team_mode(&self, workspace: &Path, id: &str, enabled: bool) -> io::Result<bool> {
        let mut session = Session::open_existing(self.location(workspace, id)?)?;
        session.set_team_mode(enabled)
    }

    /// Pin a normalized manual title to an existing session under its write lease.
    pub fn rename(
        &self,
        workspace: &Path,
        id: &str,
        proposed: &str,
        max_bytes: usize,
    ) -> io::Result<SessionTitle> {
        let title = normalize_title(proposed, max_bytes).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "session title must contain visible characters",
            )
        })?;
        let mut session = Session::open_existing(self.location(workspace, id)?)?;
        let events = session.commit(vec![manual_title_event(&title)])?;
        events
            .first()
            .and_then(SessionTitle::from_event)
            .ok_or_else(|| invalid("session title must commit a sequence"))
    }

    pub fn update_queue(
        &self,
        workspace: &Path,
        id: &str,
        item: &str,
        action: crate::QueueAction,
    ) -> io::Result<(crate::QueueActionResult, Vec<Value>)> {
        let mut session = Session::open_existing(self.location(workspace, id)?)?;
        let result =
            crate::interactive_input::apply_queue_action(&mut session, item, action, false)?;
        Ok((result, session.inbox.queued_turns().to_vec()))
    }

    /// Admit a reminder when the target session has no live writer.
    pub fn admit_scheduled_reminder(
        &self,
        workspace: &Path,
        id: &str,
        reminder: &crate::ScheduledReminder,
    ) -> io::Result<crate::ScheduleAdmission> {
        let mut session = Session::open_existing(self.location(workspace, id)?)?;
        reminder.admit(&mut session)
    }

    /// Read only the pending messages needed by the original Schedule runtime.
    pub fn pending_scheduled_reminders(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<Vec<Value>> {
        self.scheduled_reminder_snapshot(workspace, id)
            .map(|(pending, _)| pending)
    }

    /// Queue and title presence from the same committed snapshot.
    pub fn scheduled_reminder_snapshot(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<(Vec<Value>, bool)> {
        let log = self.committed_log(workspace, id)?;
        crate::scheduled_reminder::check_target(log.header())?;
        let inbox = crate::inbox::Inbox::restore(log.events())?;
        let pending = inbox
            .queued_turns()
            .iter()
            .filter(|message| message["source"]["kind"] == "schedule")
            .cloned()
            .collect();
        Ok((pending, crate::scheduled_reminder::has_title(log.events())))
    }

    /// Materialize a reserved root ID and select its preset before publishing it.
    pub fn create_scheduled_session(
        &self,
        workspace: &Path,
        id: &str,
        preset: Option<&str>,
    ) -> io::Result<()> {
        if preset == Some("") {
            return Err(invalid("the Agent preset id must be non-empty"));
        }
        let location = self.location(workspace, id)?;
        std::fs::create_dir_all(workspace)?;
        let mut session = Session::open_desktop(location, true, None)?;
        crate::scheduled_reminder::check_target(session.header())?;
        if let Some(preset) = preset
            && session.events().is_empty()
        {
            commit_agent_preset(&mut session, preset)?;
        }
        session.flush()
    }

    /// Resolve a scheduler target from its saved root header, independent of desktop selection.
    pub fn scheduled_session_workspace(&self, id: &str) -> io::Result<PathBuf> {
        let saved = self.store.stat(id)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "scheduled session not found")
        })?;
        crate::scheduled_reminder::check_target(&saved.header)?;
        let workspace = saved.header["cwd"]
            .as_str()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| invalid("scheduled session has no recorded workspace"))?;
        Ok(PathBuf::from(workspace))
    }

    /// Lightweight persistence metadata for the original scheduler's target validation.
    pub fn scheduled_target_stat(&self, id: &str) -> io::Result<Option<Value>> {
        let Some(saved) = self.store.stat(id)? else {
            return Ok(None);
        };
        let mut header = saved.header;
        if header["origin"] == "subagent" && header["delegationDepth"].as_u64().unwrap_or(0) == 0 {
            header["delegationDepth"] = json!(1);
        }
        Ok(Some(json!({"header": header, "revision": saved.revision})))
    }

    pub fn record_export_command(
        &self,
        workspace: &Path,
        id: &str,
        execution: &Value,
        input: &str,
        has_attachments: bool,
    ) -> io::Result<()> {
        let mut session = Session::open_desktop(self.location(workspace, id)?, false, None)?;
        session.commit_session_export(execution, input, has_attachments)
    }

    pub fn commit_message_feedback(
        &self,
        workspace: &Path,
        id: &str,
        write: &crate::DesktopFeedbackWrite,
    ) -> io::Result<crate::MessageFeedbackResult> {
        let mut session = Session::open_existing(self.location(workspace, id)?)?;
        write.apply(&mut session)
    }

    pub fn initial_permission(
        preset: Option<InteractivePermissionPreset>,
    ) -> io::Result<SessionPermission> {
        let config = permission_cli::config(None)?;
        if let Some(preset) = preset {
            let selected = config
                .presets
                .iter()
                .find(|entry| entry.name == preset.name())
                .ok_or_else(|| invalid("desktop default permission preset is unavailable"))?;
            return Ok(SessionPermission {
                current_value: selected.name.clone(),
                sandbox: selected.sandbox,
                approval: selected.approval,
            });
        }
        let state = Permissions {
            preset: None,
            mode: None,
            policy: None,
        };
        Ok(permission_value(&state, &config))
    }

    /// Read a parent-first view of the selected log and its workspace-local
    /// subagents. Catalog hints cover old children without a durable parent catalog record.
    pub fn compatibility_snapshot(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<CompatibilitySnapshot> {
        let log = self.location(workspace, id)?.read()?;
        let mut logs = vec![log.clone()];
        let mut subagent_catalogs: HashMap<String, Vec<Value>> = HashMap::new();
        let mut subagents = HashMap::new();
        for entry in self.compatibility_children(workspace, id)? {
            let header = &entry.header;
            let child_id = header["id"].as_str().expect("validated session id");
            let parent = header["parentSession"].as_str().expect("indexed parent");
            if parent != id && !subagents.contains_key(parent) {
                continue;
            }
            let Some(child) = self.compatibility_child_log(workspace, header)? else {
                continue;
            };
            logs.push(child.clone());
            subagent_catalogs
                .entry(parent.to_owned())
                .or_default()
                .push(child_catalog_hint(&child)?);
            subagents.insert(
                child_id.to_owned(),
                CompatibilityChildCursor {
                    next: child.events().len(),
                    revision: entry.revision,
                },
            );
        }
        Ok(CompatibilitySnapshot {
            logs,
            event_count: log.events().len(),
            subagent_catalogs,
            subagents,
        })
    }

    /// Enumerate descendants in parent-first order without decoding unchanged logs.
    pub fn compatibility_children(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<Vec<SessionSnapshot>> {
        let log = self.location(workspace, id)?.read()?;
        let scope = &log.header()["cwd"];
        let mut children: HashMap<String, Vec<SessionSnapshot>> = HashMap::new();
        for entry in self.store.list()? {
            let header = &entry.header;
            if header["origin"] == "subagent"
                && &header["cwd"] == scope
                && let Some(parent) = header["parentSession"].as_str()
            {
                children.entry(parent.to_owned()).or_default().push(entry);
            }
        }
        let mut descendants = Vec::new();
        let mut pending = vec![id.to_owned()];
        let mut visited = HashSet::from([id.to_owned()]);
        while let Some(parent) = pending.pop() {
            let Some(mut entries) = children.remove(&parent) else {
                continue;
            };
            entries.sort_unstable_by(|a, b| a.header["id"].as_str().cmp(&b.header["id"].as_str()));
            for entry in entries {
                let child = entry.header["id"].as_str().expect("validated session id");
                if visited.insert(child.to_owned()) {
                    pending.push(child.to_owned());
                    descendants.push(entry);
                }
            }
        }
        Ok(descendants)
    }

    pub fn compatibility_child_log(
        &self,
        workspace: &Path,
        expected: &Value,
    ) -> io::Result<Option<std::sync::Arc<SessionLog>>> {
        let id = expected["id"]
            .as_str()
            .ok_or_else(|| invalid("missing child id"))?;
        match self.committed_log(workspace, id) {
            Ok(child)
                if ["origin", "cwd", "parentSession"]
                    .into_iter()
                    .all(|key| child.header()[key] == expected[key]) =>
            {
                Ok(Some(child))
            }
            Ok(_) => Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Read only the requested public values at one committed cut. An unchanged
    /// cut needs neither event replay nor another copy of the values.
    pub fn client_projections(
        &self,
        workspace: &Path,
        id: &str,
        keys: &[String],
        after: Option<i64>,
        activation: &crate::GoalActivation,
    ) -> io::Result<Value> {
        let log = self.committed_log(workspace, id)?;
        let events = log.events();
        let seq = events
            .last()
            .and_then(|event| event["seq"].as_i64())
            .unwrap_or(-1);
        if after == Some(seq) {
            return Ok(Value::Null);
        }
        let projections = SessionProjections::restore(events);
        let mut snapshot = projections.snapshot(log.header(), events)?;
        let values = snapshot["values"]
            .as_object_mut()
            .expect("projection values");
        values.retain(|key, _| keys.contains(key));
        if keys.iter().any(|key| key == "plan") {
            let (active, entered) = projections.plan_mode_status();
            values.insert(
                "plan".into(),
                json!({ "active": active, "entered": entered }),
            );
        }
        if keys.iter().any(|key| key == "goal") {
            let goal = crate::goals::interactive::view(events, activation)?;
            values.insert("goal".into(), json!({ "goal": goal }));
        }
        snapshot["sessionId"] = json!(id);
        Ok(snapshot)
    }

    pub fn committed_log(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<std::sync::Arc<dshr_session_log::SessionLog>> {
        self.location(workspace, id)?.read()
    }

    pub fn goal(
        &self,
        workspace: &Path,
        id: &str,
        activation: &crate::GoalActivation,
    ) -> io::Result<Option<Value>> {
        let log = self.committed_log(workspace, id)?;
        crate::goals::interactive::view(log.events(), activation)
    }

    pub fn apply_goal(
        &self,
        workspace: &Path,
        id: &str,
        action: crate::GoalAction,
        activation: &crate::GoalActivation,
        settings: crate::GoalSettings,
    ) -> io::Result<crate::GoalActionResult> {
        let mut session = Session::open(self.location(workspace, id)?)?;
        crate::goals::interactive::apply(&mut session, action, activation, settings.max_rounds)
    }

    pub fn execute_goal_command(
        &self,
        workspace: &Path,
        id: &str,
        command: crate::GoalCommand,
        activation: &crate::GoalActivation,
        settings: crate::GoalSettings,
    ) -> io::Result<crate::GoalCommandReceipt> {
        let mut session = Session::open(self.location(workspace, id)?)?;
        crate::goals::interactive::execute_command(
            &mut session,
            command,
            activation,
            settings.max_rounds,
            settings.auto_continue,
        )
    }

    pub fn execute_plan_command(
        &self,
        workspace: &Path,
        id: &str,
        command: crate::PlanCommand,
    ) -> io::Result<crate::PlanCommandReceipt> {
        let mut session = Session::open(self.location(workspace, id)?)?;
        session.prepare_plan_command()?;
        session.execute_desktop_plan_command(command, false)
    }

    /// Fork an ordinary session from an exact committed cut without opening its writer.
    pub fn fork_session(
        &self,
        workspace: &Path,
        id: &str,
        at_seq: Option<u64>,
        allow_migration: bool,
    ) -> io::Result<SessionFork> {
        let source = self.committed_log(workspace, id)?;
        if source.header()["origin"] == "subagent" {
            return Ok(SessionFork::Unavailable);
        }
        if !allow_migration
            && self
                .store
                .stat(id)?
                .and_then(|entry| entry.artifact)
                .is_some_and(|artifact| artifact.format_status == "migration-required")
        {
            return Ok(SessionFork::MigrationRequired);
        }
        let events = source.events();
        let boundary = match at_seq {
            Some(seq) => usize::try_from(seq)
                .ok()
                .filter(|&index| events.get(index).is_some_and(|event| event["seq"] == seq)),
            None => latest_completed_prefix(events),
        };
        let Some(boundary) = boundary else {
            return Ok(SessionFork::Unavailable);
        };
        let child = format!("session-{}", new_id()?);
        let mut header = json!({
            "type": "session", "version": dshr_session_log::VERSION, "id": child,
            "createdAt": crate::now(), "cwd": source.header()["cwd"],
            "isSeeded": true, "delegationDepth": 0,
        });
        if let Some(preset) = recorded_agent_preset(source.header(), events) {
            header["agentPreset"] = json!(preset);
        }
        let cut = boundary + 1;
        let mut seed = events[..cut].to_vec();
        seed.push(json!({"type": "session/end-seed", "seq": cut,
            "time": events[boundary]["time"], "data": {"inherited": true}}));
        let closers = crate::recovery::fork_closers(&seed)?;
        seed.extend(crate::session::number_events(closers, cut + 1));
        self.store
            .import_copy(&SessionLog::from_snapshot(header, seed)?)?;
        Ok(SessionFork::Created(child))
    }

    /// Apply the same permission transition used by turns and CLI overrides.
    pub fn set_permission(
        &self,
        workspace: &Path,
        id: &str,
        preset: &str,
    ) -> io::Result<SessionPermission> {
        self.set_permission_before_mode_change(workspace, id, preset, |_| Ok(()))
    }

    pub fn set_permission_before_mode_change(
        &self,
        workspace: &Path,
        id: &str,
        preset: &str,
        before_mode_change: impl FnOnce(&mut Session) -> io::Result<()>,
    ) -> io::Result<SessionPermission> {
        if !workspace.is_dir() {
            return Err(invalid("workspace must be an existing directory"));
        }
        let config = permission_cli::config(None)?;
        let mut session = Session::open_desktop(self.location(workspace, id)?, true, None)?;
        let changes =
            session.permission_updates(&session.permissions()?, &config, Some(preset), None)?;
        before_sandbox_mode_change(&mut session, &changes, before_mode_change)?;
        if !changes.is_empty() {
            session.commit(changes)?;
        }
        Ok(permission_value(&session.permissions()?, &config))
    }

    /// Record the next request route using the official v4 selection event.
    pub fn set_model(
        &self,
        workspace: &Path,
        id: &str,
        model: &str,
        effort: Option<ReasoningEffort>,
        default_permission: Option<InteractivePermissionPreset>,
    ) -> io::Result<SessionModel> {
        self.set_model_selection(
            workspace,
            id,
            SessionModel::native(model, effort)?,
            default_permission,
        )
    }

    pub fn set_model_selection(
        &self,
        workspace: &Path,
        id: &str,
        selection: SessionModel,
        default_permission: Option<InteractivePermissionPreset>,
    ) -> io::Result<SessionModel> {
        if !workspace.is_dir() {
            return Err(invalid("workspace must be an existing directory"));
        }
        let selection = selection.checked()?;
        let mut session = Session::open(self.location(workspace, id)?)?;
        let mut records = Vec::new();
        if let Some(preset) = default_permission
            && session.inherits_default_permission()?
        {
            records = session.permission_updates(
                &session.permissions()?,
                &permission_cli::config(None)?,
                Some(preset.name()),
                None,
            )?;
        }
        Ok(commit_model_selection(&mut session, selection, records)?.selected)
    }

    /// Record a selection from a client bound to an already saved session.
    pub fn select_existing_model(
        &self,
        workspace: &Path,
        id: &str,
        model: &str,
        effort: Option<ReasoningEffort>,
    ) -> io::Result<ModelSelectionOutcome> {
        self.select_existing_model_route(workspace, id, SessionModel::native(model, effort)?)
    }

    pub fn select_existing_model_route(
        &self,
        workspace: &Path,
        id: &str,
        selection: SessionModel,
    ) -> io::Result<ModelSelectionOutcome> {
        if !workspace.is_dir() {
            return Err(invalid("workspace must be an existing directory"));
        }
        let selection = selection.checked()?;
        let mut session = Session::open_existing(self.location(workspace, id)?)?;
        commit_model_selection(&mut session, selection, Vec::new())
    }

    /// Execute a permission preset command for an existing session with a durable receipt.
    pub fn execute_permission_command(
        &self,
        workspace: &Path,
        id: &str,
        preset: &str,
    ) -> io::Result<PermissionCommandOutcome> {
        self.execute_permission_command_before_mode_change(workspace, id, preset, |_| Ok(()))
    }

    pub fn execute_permission_command_before_mode_change(
        &self,
        workspace: &Path,
        id: &str,
        preset: &str,
        before_mode_change: impl FnOnce(&mut Session) -> io::Result<()>,
    ) -> io::Result<PermissionCommandOutcome> {
        if !workspace.is_dir() {
            return Err(invalid("workspace must be an existing directory"));
        }
        let mut session = Session::open_desktop(self.location(workspace, id)?, false, None)?;
        commit_permission_command(&mut session, preset, before_mode_change)
    }

    fn location(&self, workspace: &Path, id: &str) -> io::Result<SessionLocation> {
        SessionLocation::new(
            PersistenceBackend::Rust(self.store.clone()),
            workspace,
            id.to_owned(),
            true,
        )
    }
}

pub(crate) fn preview_permission_preset(preset: &str) -> io::Result<SessionPermission> {
    let config = permission_cli::config(None)?;
    let found = config
        .presets
        .iter()
        .find(|entry| entry.name == preset)
        .ok_or_else(|| invalid("unsupported permission preset"))?;
    Ok(SessionPermission {
        current_value: found.name.clone(),
        sandbox: found.sandbox,
        approval: found.approval,
    })
}

pub(crate) fn commit_permission_command(
    session: &mut Session,
    preset: &str,
    before_mode_change: impl FnOnce(&mut Session) -> io::Result<()>,
) -> io::Result<PermissionCommandOutcome> {
    let config = permission_cli::config(None)?;
    let current = session.permissions()?;
    let previous_value = permission_value(&current, &config).current_value;
    let changes = session.permission_updates(&current, &config, Some(preset), None)?;
    before_sandbox_mode_change(session, &changes, before_mode_change)?;
    let command_id = new_id()?;
    let mut events = vec![json!({"type": "command/run", "data": {
        "commandId": command_id, "name": "permission", "args": format!(" {preset}"),
        "source": {"kind": "user"},
    }})];
    events.extend(changes);
    events.push(json!({"type": "command/done", "data": {
        "commandId": command_id, "kind": "success", "text": format!("preset {preset}"),
    }}));
    let batch = session.commit(events)?;
    let through_seq = batch
        .last()
        .and_then(|event| event["seq"].as_u64())
        .ok_or_else(|| invalid("permission command must commit a sequence"))?;
    let last_permission_seq = batch
        .iter()
        .rev()
        .find(|event| {
            matches!(
                event["type"].as_str(),
                Some("permission/preset" | "sandbox/mode" | "approval/policy")
            )
        })
        .and_then(|event| event["seq"].as_u64());
    let permission = permission_value(&session.permissions()?, &config);
    Ok(PermissionCommandOutcome {
        command_id,
        permission_seq: if previous_value == permission.current_value {
            None
        } else {
            last_permission_seq
        },
        permission,
        through_seq,
    })
}

pub(crate) fn normalize_title(proposed: &str, max_bytes: usize) -> Option<String> {
    let mut title = crate::title_text::clean(proposed);
    title.truncate(
        title[..title.floor_char_boundary(max_bytes)]
            .trim_end()
            .len(),
    );
    (!title.is_empty()).then_some(title)
}

pub(crate) fn manual_title_event(title: &str) -> Value {
    json!({"type": "session/title", "data": {
        "title": title, "messageSeqs": [], "source": {"kind": "user"},
    }})
}

fn before_sandbox_mode_change(
    session: &mut Session,
    changes: &[Value],
    before: impl FnOnce(&mut Session) -> io::Result<()>,
) -> io::Result<()> {
    if changes.iter().any(|event| event["type"] == "sandbox/mode") {
        before(session)?;
    }
    Ok(())
}

fn latest_completed_prefix(events: &[Value]) -> Option<usize> {
    let end = events
        .iter()
        .rposition(|event| event["type"] == "turn/end")?;
    let standalone = events[end + 1..].iter().take_while(|event| {
        !matches!(
            event["type"].as_str(),
            Some("turn/start" | "agent/inbox/spliced")
        ) && !(event["type"] == "user/message" && event["surfaceOp"] == "append")
    });
    Some(end + standalone.count())
}

pub(crate) fn inherits_default_permission(
    header: &Value,
    events: &[Value],
    projections: &SessionProjections,
    permission: &Permissions<'_>,
) -> bool {
    permission.preset.is_none()
        && permission.mode.is_none()
        && permission.policy.is_none()
        && header["isSeeded"] != true
        && !projections.has_seed_boundary()
        && !events.iter().any(|event| {
            matches!(
                event["type"].as_str(),
                Some("turn/start" | "user/message" | "model/selection")
            )
        })
}

pub(crate) fn recorded_agent_preset<'a>(header: &'a Value, events: &'a [Value]) -> Option<&'a str> {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == "agent-preset/selected")
        .map_or(
            &header["agentPreset"],
            |event| &event["data"]["agentPreset"],
        )
        .as_str()
}

fn tool_history(events: &[Value]) -> (Vec<Value>, Vec<SessionToolSubcall>) {
    let mut calls = Vec::new();
    let mut subcalls = Vec::new();
    // PTC dispatches have root identities and inherit the enclosing step.
    let mut roots = HashMap::new();
    for event in events {
        match event["type"].as_str() {
            Some("tool/call") => {
                calls.push(event.clone());
                if let Some((id, seq)) = event["data"]["callId"].as_str().zip(event["seq"].as_u64())
                {
                    roots.insert(id, seq);
                }
            }
            Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch") => {
                if let Some(root_dispatch_seq) = event["data"]["rootCallId"]
                    .as_str()
                    .and_then(|id| roots.get(id))
                {
                    subcalls.push(SessionToolSubcall {
                        root_dispatch_seq: *root_dispatch_seq,
                        event: event.clone(),
                    });
                }
            }
            Some("step/end" | "turn/end") => roots.clear(),
            _ => (),
        }
    }
    (calls, subcalls)
}

fn shadowed_transcript(events: &[Value], surface: &[&Value]) -> Vec<Value> {
    if !events.iter().any(|event| event["surfaceOp"].is_object()) {
        return Vec::new();
    }
    let visible: std::collections::HashSet<_> = surface
        .iter()
        .filter_map(|event| event["seq"].as_u64())
        .collect();
    events
        .iter()
        .filter(|event| {
            event["surfaceOp"] == "append"
                && match event["type"].as_str() {
                    Some("assistant/message" | "tool/result") => true,
                    Some("user/message") => matches!(
                        event["data"]["source"]["kind"].as_str(),
                        Some("user" | "retry" | "tool-jobs" | "schedule")
                    ),
                    _ => false,
                }
                && event["seq"]
                    .as_u64()
                    .is_some_and(|seq| !visible.contains(&seq))
        })
        .cloned()
        .collect()
}

fn model_activity(events: &[Value], session_id: &str) -> Vec<Value> {
    let mut activity = Vec::new();
    let mut retry_step_open = false;
    let mut delivery_turn = None;
    for event in events {
        match event["type"].as_str() {
            Some("llm/retry" | "llm/retry-started") => {
                retry_step_open = true;
                activity.push(event.clone());
            }
            Some(crate::present::EVENT) => {
                delivery_turn = event["data"]["turn"].as_u64();
                activity.push(event.clone());
            }
            Some("workspace/changes") if event["data"]["dshrArchive"].is_string() => {
                activity.push(event.clone())
            }
            Some("feedback/message-put" | "feedback/message-delete")
                if event["data"]["sessionId"] == session_id =>
            {
                activity.push(event.clone())
            }
            Some("step/end" | "turn/end") => {
                let closes_delivery = event["type"] == "turn/end"
                    && delivery_turn.is_some()
                    && delivery_turn == event["data"]["turn"].as_u64();
                if event["type"] == "turn/end"
                    || retry_step_open
                    || closes_delivery
                    || matches!(
                        event["data"]["reason"]["kind"].as_str(),
                        Some("error" | "interrupted")
                    )
                {
                    activity.push(event.clone());
                }
                if closes_delivery {
                    delivery_turn = None;
                }
                retry_step_open = false;
            }
            _ => (),
        }
    }
    activity
}

fn command_history(events: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let mut running = HashMap::new();
    let mut goal_runs = Vec::new();
    let mut results = Vec::new();
    for event in events {
        let data = &event["data"];
        let Some(id) = data["commandId"].as_str() else {
            continue;
        };
        match event["type"].as_str() {
            Some("command/run")
                if let Some(
                    name @ ("goal" | "compact" | "plan" | "feedback" | "export" | "team"),
                ) = data["name"].as_str() =>
            {
                running.insert(id, name);
                if name == "goal" {
                    goal_runs.push(event.clone());
                }
            }
            Some("command/done") if let Some(name) = running.remove(id) => {
                let mut entry = event.clone();
                entry["data"]["name"] = json!(name);
                if name == "compact" {
                    let events = compaction_command_events(events, data);
                    if !events.is_empty() {
                        entry["compactionEvents"] = json!(events);
                    }
                }
                results.push(entry);
            }
            _ => {}
        }
    }
    (goal_runs, results)
}

fn compaction_command_events(events: &[Value], result: &Value) -> Vec<Value> {
    let Some(command_id) = result["commandId"].as_str() else {
        return Vec::new();
    };
    let Some(checkpoint) = events.iter().rev().find(|event| {
        let source = &event["data"]["source"];
        event["type"] == "user/message"
            && (event["surfaceOp"]["op"] == "replace" || event["surfaceOp"] == "replace")
            && source["kind"] == "compact-checkpoint"
            && source["sourceCommandId"] == command_id
            && source["compactionId"].is_string()
    }) else {
        return Vec::new();
    };
    let compaction = &checkpoint["data"]["source"]["compactionId"];
    let checkpoint_seq = checkpoint["seq"].as_u64();
    let cited_seq = result["sourceEventSeq"].as_u64();
    let summary = events.iter().rev().find(|event| {
        let seq = event["seq"].as_u64();
        event["type"] == "compaction/summary"
            && event["data"]["compactionId"] == *compaction
            && event["data"]["sourceCommandId"] == command_id
            && seq < checkpoint_seq
            && cited_seq.is_none_or(|cited| seq == Some(cited))
    });
    summary.into_iter().chain([checkpoint]).cloned().collect()
}

pub(crate) fn agent_preset_locked(header: &Value, events: &[Value]) -> bool {
    header["origin"] == "subagent" || events.iter().any(|event| event["type"] == "turn/start")
}

pub(crate) fn commit_agent_preset(
    session: &mut Session,
    preset: &str,
) -> io::Result<Option<Value>> {
    if preset.is_empty() {
        return Err(invalid("the Agent preset id must be non-empty"));
    }
    if agent_preset_locked(session.header(), session.events()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "This session has already started",
        ));
    }
    if recorded_agent_preset(session.header(), session.events()) == Some(preset) {
        return Ok(None);
    }
    let events = session.commit(vec![
        json!({"type":"agent-preset/selected","data":{"agentPreset":preset}}),
    ])?;
    Ok(events.first().cloned())
}

/// Recover a catalog entry for older logs without an explicit parent record.
pub fn child_catalog_hint(log: &SessionLog) -> io::Result<Value> {
    let own = &log.events()[log.inherited_event_count()?..];
    let descriptor = own
        .iter()
        .rfind(|event| event["type"] == "subagent/descriptor")
        .map(|event| &event["data"]);
    let descriptor = descriptor.filter(|data| data["version"] == 3);
    let mode = descriptor
        .and_then(|data| data["mode"].as_str())
        .filter(|mode| matches!(*mode, "one-shot" | "continuable"))
        .unwrap_or("unknown");
    let mut hint =
        json!({ "id": log.header()["id"], "createdAt": log.header()["createdAt"], "mode": mode });
    if let Some(label) = descriptor.and_then(|data| data["label"].as_str()) {
        hint["label"] = json!(label);
    }
    Ok(hint)
}

fn commit_model_selection(
    session: &mut Session,
    selected: SessionModel,
    mut records: Vec<Value>,
) -> io::Result<ModelSelectionOutcome> {
    let last_used = last_used_selection(session.events()).and_then(SessionModel::from_fields);
    let selection_seq = if SessionModel::recorded(session.events()).as_ref() == Some(&selected) {
        None
    } else {
        records.push(json!({"type": "model/selection", "data": selected}));
        let batch = session.commit(records)?;
        let seq = batch.last().and_then(|event| event["seq"].as_u64());
        Some(seq.ok_or_else(|| invalid("model selection must commit a sequence"))?)
    };
    Ok(ModelSelectionOutcome {
        selected,
        last_used,
        selection_seq,
    })
}

fn permission_value(state: &Permissions<'_>, config: &PermissionConfig) -> SessionPermission {
    SessionPermission {
        current_value: state
            .current(config)
            .map_or("custom", |preset| &preset.name)
            .to_owned(),
        sandbox: state.mode.unwrap_or(config.sandbox),
        approval: state.policy.unwrap_or(config.approval),
    }
}

#[cfg(test)]
mod command_rendering_tests {
    use super::*;

    #[test]
    fn history_projects_own_compaction_and_team_results() {
        let log = [
            json!({"seq":0, "type":"command/run", "data":{"commandId":"compact-a", "name":"compact"}}),
            json!({"seq":1, "type":"compaction/summary", "data":{"compactionId":"a", "sourceCommandId":"compact-other"}}),
            json!({"seq":2, "type":"compaction/summary", "data":{"compactionId":"a", "sourceCommandId":"compact-a"}}),
            json!({"seq":3, "type":"user/message", "surfaceOp":{"op":"replace"}, "data":{
                "source":{"kind":"compact-checkpoint", "compactionId":"a", "sourceCommandId":"compact-a"}}}),
            json!({"seq":4, "type":"command/done", "data":{
                "commandId":"compact-a", "kind":"success", "sourceEventSeq":2}}),
            json!({"seq":5, "type":"command/run", "data":{"commandId":"team-a", "name":"team"}}),
            json!({"seq":6, "type":"command/done", "data":{"commandId":"team-a", "kind":"error", "text":"Team unavailable"}}),
            json!({"seq":7, "time":123, "type":"command/run", "data":{"commandId":"goal-a", "name":"goal", "args":" first"}}),
            json!({"seq":8, "time":124, "type":"command/run", "data":{"commandId":"goal-b", "name":"goal", "args":" second"}}),
            json!({"seq":9, "time":125, "type":"command/done", "data":{"commandId":"goal-a", "kind":"success", "text":"Goal updated"}}),
        ];
        let (goal_runs, results) = command_history(&log);
        assert_eq!(goal_runs, log[7..9]);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["compactionEvents"], json!([log[2], log[3]]));
        assert_eq!(results[1]["data"]["name"], "team");
        assert_eq!(results[2]["data"]["commandId"], "goal-a");
        assert_eq!(results[2]["data"]["name"], "goal");
        let wrong_citation = json!({"commandId":"compact-a", "kind":"success", "sourceEventSeq":1});
        assert_eq!(
            compaction_command_events(&log, &wrong_citation),
            vec![log[3].clone()]
        );
    }
}
