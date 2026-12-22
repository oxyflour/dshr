use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use dshr_agent_core::{
    Cancellation, InputPlacement, InteractiveChildControl, InteractiveChildNotifications,
    InteractiveDelegation, InteractiveInput, InteractiveSubagentImageUnsupported, InteractiveTurn,
    Notification, SubmittedPrompt, packaged_file_search_available, prompt_receipts,
    run_interactive_subagent,
};

use crate::compatibility_journal::TurnJournal;
use crate::compatibility_turns::{ActionReply, ActionResult, WorkspaceActivityItem};
use crate::workspace_state::WorkspaceState;

pub(super) struct ActiveSession {
    pub(super) store: dshr_agent_core::InteractiveSessions,
    pub(super) workspace: PathBuf,
    pub(super) id: String,
}

#[derive(Clone, Default)]
pub(super) struct ChildTurns {
    #[cfg(test)]
    pub(super) comparison_mcp: Arc<Mutex<Option<crate::compatibility_host::McpChannel>>>,
    state: Arc<Mutex<ChildTurnsState>>,
    #[allow(dead_code)]
    script: Option<PathBuf>,
    shells: Arc<dshr_agent_core::DesktopShellSessions>,
    office_workers: Arc<dshr_agent_core::DesktopOfficeWorkers>,
    titles: Option<Arc<dshr_agent_core::DesktopTitleTasks>>,
    activity_updates: Option<async_channel::Sender<()>>,
    observers: Observers,
}

type Observers = Arc<Mutex<Vec<(String, async_channel::Sender<()>)>>>;

#[derive(Default)]
struct ChildTurnsState {
    children: HashMap<String, ActiveChild>,
    closed: bool,
}

struct ActiveChild {
    root: String,
    workspace: PathBuf,
    input: InteractiveInput,
    cancellation: Cancellation,
    completion: async_channel::Receiver<()>,
    journal: TurnJournal,
    receipts: HashMap<String, Receipt>,
}

#[allow(dead_code)]
enum Receipt {
    Pending(Vec<ActionReply>),
    Admitted(String),
}

struct ObservedChild {
    children: ChildTurns,
    id: String,
    journal: TurnJournal,
    _completion: async_channel::Sender<()>,
}

impl ObservedChild {
    fn notify(&self, notification: Notification<'_>) -> io::Result<()> {
        self.children.publish(&self.id, &self.journal, notification);
        Ok(())
    }
}

impl Drop for ObservedChild {
    fn drop(&mut self) {
        self.journal.finish();
        self.children.finish(&self.id, None);
    }
}

impl ChildTurns {
    pub(super) fn new(script: Option<PathBuf>) -> Self {
        Self {
            script,
            ..Self::default()
        }
    }

    pub(super) fn with_job_wakes(
        mut self,
        send: async_channel::Sender<dshr_agent_core::DesktopJobWake>,
    ) -> Self {
        self.shells = Arc::new(dshr_agent_core::DesktopShellSessions::with_job_wakes(
            move |wake| {
                let _ = send.try_send(wake);
            },
        ));
        self
    }

    pub(super) fn with_title_updates(
        mut self,
        send: async_channel::Sender<dshr_agent_core::DesktopTitleUpdate>,
    ) -> Self {
        self.titles = Some(Arc::new(dshr_agent_core::DesktopTitleTasks::new(
            move |update| {
                let _ = send.try_send(update);
            },
        )));
        self
    }

    pub(super) fn with_activity_updates(mut self, updates: async_channel::Sender<()>) -> Self {
        self.activity_updates = Some(updates);
        self
    }

    // Only a wakeup crosses this channel. The reader resolves its own root and workspace.
    pub(super) fn watch_child(&self, id: &str) -> async_channel::Receiver<()> {
        let (send, recv) = async_channel::bounded(1);
        let mut listeners = self.observers.lock().unwrap_or_else(|err| err.into_inner());
        listeners.retain(|(_, sender)| !sender.is_closed());
        listeners.push((id.to_owned(), send));
        recv
    }

    fn wake_child(&self, id: &str) {
        self.observers
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .retain(|(child, sender)| {
                if child == id {
                    let _ = sender.try_send(());
                }
                !sender.is_closed()
            });
    }

    fn notify_activity(&self) {
        if let Some(updates) = &self.activity_updates {
            let _ = updates.try_send(());
        }
    }

    #[cfg(test)]
    pub(super) fn delegation(
        &self,
        home: &Path,
        workspace: &Path,
        root: &str,
        preset: Option<&str>,
    ) -> Option<InteractiveDelegation> {
        let (tools, new_session_model_policy) =
            crate::delegation_preferences::load(home, preset).ok()?;
        self.bind_delegation(workspace, root, tools, new_session_model_policy)
    }

    #[cfg(test)]
    pub(super) fn resolve_preset(
        &self,
        home: &Path,
        workspace: &Path,
        root: &str,
        recorded: Option<&str>,
        locked: bool,
    ) -> io::Result<dshr_agent_core::InteractivePresetTurn> {
        let runtime = crate::delegation_preferences::resolve_turn(home, recorded, locked)?;
        Ok(self.bind_runtime(workspace, root, runtime))
    }

    pub(super) fn bind_runtime(
        &self,
        workspace: &Path,
        root: &str,
        runtime: crate::delegation_preferences::PresetRuntime,
    ) -> dshr_agent_core::InteractivePresetTurn {
        dshr_agent_core::InteractivePresetTurn {
            default_preset: runtime.default_preset,
            allowed_tools: runtime.native_tools,
            goal_tools: runtime.goal_tools,
            team: runtime.team,
            plan_section: runtime.plan_section,
            todo_parallel: runtime.todo_parallel,
            present_max_files: runtime.present_max_files,
            workspace_changes: runtime.workspace_changes,
            skills: runtime.skills,
            workspace_dependencies: runtime.workspace_dependencies,
            office: runtime
                .office
                .map(|office| office.with_workers(Arc::clone(&self.office_workers))),
            questions: runtime.questions,
            web: runtime.web,
            shell: runtime.shell,
            shell_sessions: Some(Arc::clone(&self.shells)),
            title_tasks: self.titles.clone(),
            delegation: self.bind_delegation(workspace, root, runtime.tools, runtime.policy),
            ptc: runtime.ptc,
            mcp: None,
        }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_root_preset(
        &self,
        home: &Path,
        workspace: &Path,
        root: &str,
        recorded: Option<&str>,
        locked: bool,
        host: Option<crate::compatibility_host::McpChannel>,
        cancellation: &Cancellation,
    ) -> io::Result<dshr_agent_core::InteractivePresetTurn> {
        let mut resolved = self.resolve_preset(home, workspace, root, recorded, locked)?;
        resolved.mcp = crate::mcp::desktop_mcp(
            home,
            host,
            recorded.or(resolved.default_preset.as_deref()),
            workspace,
            root,
            cancellation,
        )?;
        Ok(resolved)
    }

    pub(super) fn close_session_shell(
        &self,
        session: &mut dshr_agent_core::Session,
    ) -> io::Result<()> {
        self.shells.close_session(session)
    }

    pub(super) fn submit_job_command(
        &self,
        workspace: &Path,
        session_id: &str,
        command: dshr_agent_core::DesktopJobCommand,
        reply: impl FnOnce(ActionResult) + Send + 'static,
    ) -> io::Result<()> {
        self.shells
            .submit_job_command(workspace, session_id, command, move |result| {
                let result = match result {
                    Ok(frame) => ActionResult::Job(frame),
                    Err(_) => ActionResult::Unavailable,
                };
                reply(result);
            })
    }

    pub(super) fn archive_job_activity(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<
        Option<tokio::task::JoinHandle<io::Result<Vec<dshr_agent_core::DesktopJobActivity>>>>,
    > {
        self.shells.archive_job_activity(workspace, id)
    }

    pub(super) fn stop_archived_jobs(
        &self,
        workspace: &Path,
        id: &str,
    ) -> io::Result<Option<tokio::task::JoinHandle<io::Result<()>>>> {
        self.shells.stop_archived_jobs(workspace, id)
    }

    fn bind_delegation(
        &self,
        workspace: &Path,
        root: &str,
        tools: dshr_agent_core::InteractiveSubagentTools,
        new_session_model_policy: Option<Vec<dshr_agent_core::ChildModelRoute>>,
    ) -> Option<InteractiveDelegation> {
        if !tools.is_enabled() && new_session_model_policy.is_none() {
            return None;
        }
        let observer = self.clone();
        let workspace = workspace.to_owned();
        let root = root.to_owned();
        let controls = self.clone();
        let active_workspace = workspace.clone();
        let active_root = root.clone();
        Some(InteractiveDelegation {
            tools,
            new_session_model_policy,
            observe: Arc::new(move |id, cancel, input| {
                observer.observe_native_child(&workspace, &root, id, cancel, input)
            }),
            active_child: Arc::new(move |id| {
                let state = controls.lock();
                let child = state.children.get(id)?;
                (child.root == active_root && child.workspace == active_workspace).then(|| {
                    InteractiveChildControl {
                        input: child.input.clone(),
                        cancellation: child.cancellation.clone(),
                    }
                })
            }),
        })
    }

    pub(super) fn observe_native_child(
        &self,
        workspace: &Path,
        root: &str,
        id: &str,
        cancellation: Cancellation,
        input: InteractiveInput,
    ) -> io::Result<InteractiveChildNotifications> {
        let mut state = self.lock();
        if state.closed {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "desktop is closing",
            ));
        }
        if state.children.contains_key(id) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "subagent already has a desktop owner",
            ));
        }
        let (completion, finished) = async_channel::bounded(1);
        let journal = TurnJournal::new();
        state.children.insert(
            id.into(),
            ActiveChild {
                root: root.into(),
                workspace: workspace.to_owned(),
                input,
                cancellation,
                completion: finished,
                journal: journal.clone(),
                receipts: HashMap::new(),
            },
        );
        drop(state);
        self.wake_child(id);
        self.notify_activity();
        let lease = ObservedChild {
            children: self.clone(),
            id: id.into(),
            journal,
            _completion: completion,
        };
        Ok(Box::new(move |event| lease.notify(event)))
    }

    #[allow(dead_code)]
    pub(super) fn submit(
        &self,
        home: &Path,
        scope: &ActiveSession,
        child: String,
        prompt: SubmittedPrompt,
        placement: InputPlacement,
        reply: ActionReply,
    ) {
        let result = self.deliver(home, scope, child, prompt, placement, &reply);
        if let Some(result) = result {
            let _ = reply.send(result);
        }
    }

    #[allow(dead_code)]
    fn deliver(
        &self,
        home: &Path,
        scope: &ActiveSession,
        child: String,
        prompt: SubmittedPrompt,
        placement: InputPlacement,
        reply: &ActionReply,
    ) -> Option<ActionResult> {
        let mut state = self.lock();
        if state.closed {
            return Some(ActionResult::Unavailable);
        }
        match WorkspaceState::load(home) {
            Ok(flags) if flags.flags(&scope.id).archived => {
                return Some(ActionResult::WorkspaceArchived);
            }
            Err(_) => return Some(ActionResult::Unavailable),
            Ok(_) => (),
        }
        if let Some(active) = state.children.get_mut(&child) {
            if active.root != scope.id || active.workspace != scope.workspace {
                return Some(ActionResult::ChildUnauthorized);
            }
            match active.receipts.get_mut(&prompt.request_id) {
                Some(Receipt::Admitted(id)) => return Some(ActionResult::ChildPrompt(id.clone())),
                Some(Receipt::Pending(replies)) => replies.push(reply.clone()),
                None => {
                    if active.cancellation.is_cancelled()
                        || active.input.submit_remote(&prompt, placement).is_err()
                    {
                        return Some(ActionResult::Busy);
                    }
                    active
                        .receipts
                        .insert(prompt.request_id, Receipt::Pending(vec![reply.clone()]));
                }
            }
            return None;
        }
        if state.children.len() >= 8 {
            return Some(ActionResult::Busy);
        }
        let request_id = prompt.request_id.clone();
        let root = scope.id.clone();
        let input = InteractiveInput::default();
        let journal = TurnJournal::new();
        let cancellation = Cancellation::default();
        let (completion, finished) = async_channel::bounded(1);
        let turn = InteractiveTurn {
            data_dir: home.join("sessions"),
            dsh_home: home.to_owned(),
            workspace: scope.workspace.clone(),
            session_id: child.clone(),
            prompt: prompt.text(),
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(input.clone()),
            submitted_prompt: Some(prompt),
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: crate::compatibility_host::desktop_installation().ok(),
            scripted_model: self.script.clone(),
            allowed_tools: registered_tools(),
        };
        let runner = self.clone();
        let worker_cancel = cancellation.clone();
        let worker_journal = journal.clone();
        let id = child.clone();
        let worker_root = root.clone();
        let worker_home = turn.dsh_home.clone();
        let worker_workspace = turn.workspace.clone();
        let task = thread::Builder::new()
            .name("dshr-child-turn".into())
            .spawn(move || {
                let mut registrations = None;
                let result = run_interactive_subagent(
                    turn,
                    &worker_root,
                    |recorded, _| {
                        let catalog = crate::delegation_preferences::TurnCatalog::read(
                            &worker_home,
                            recorded,
                            &worker_cancel,
                        )?;
                        registrations = Some(catalog.lease);
                        let mut resolved =
                            runner.bind_runtime(&worker_workspace, &worker_root, catalog.runtime);
                        resolved.mcp = crate::mcp::turn(
                            &worker_home,
                            catalog.services,
                            #[cfg(test)]
                            runner.comparison_mcp.lock().unwrap().clone(),
                            None,
                            recorded.or(resolved.default_preset.as_deref()),
                            &worker_workspace,
                            &worker_root,
                            &worker_cancel,
                        )?;
                        Ok(resolved)
                    },
                    &worker_cancel,
                    &mut |notification| {
                        runner.publish(&id, &worker_journal, notification);
                        Ok(())
                    },
                );
                worker_journal.finish();
                runner.finish(&id, result.err());
                drop(completion);
            });
        if task.is_err() {
            return Some(ActionResult::Unavailable);
        }
        state.children.insert(
            child.clone(),
            ActiveChild {
                root,
                workspace: scope.workspace.clone(),
                input,
                cancellation,
                completion: finished,
                journal,
                receipts: HashMap::from([(request_id, Receipt::Pending(vec![reply.clone()]))]),
            },
        );
        drop(state);
        self.wake_child(&child);
        self.notify_activity();
        None
    }

    fn publish(&self, id: &str, journal: &TurnJournal, notification: Notification<'_>) {
        match notification {
            Notification::Committed { event, .. } => {
                journal.committed(event);
                self.admitted(id, event);
            }
            Notification::AssistantDelta(delta) => journal.assistant_delta(delta),
            Notification::Text { .. }
            | Notification::PlanReview { .. }
            | Notification::PlanReviewClosed(_)
            | Notification::Question { .. }
            | Notification::QuestionClosed { .. } => (),
        }
        self.wake_child(id);
    }

    fn admitted(&self, child: &str, event: &serde_json::Value) {
        for (request, message) in prompt_receipts(event) {
            let mut state = self.lock();
            let Some(child) = state.children.get_mut(child) else {
                return;
            };
            if let Some(receipt @ Receipt::Pending(_)) = child.receipts.get_mut(request) {
                let Receipt::Pending(replies) =
                    std::mem::replace(receipt, Receipt::Admitted(message.into()))
                else {
                    unreachable!()
                };
                for reply in replies {
                    let _ = reply.send(ActionResult::ChildPrompt(message.into()));
                }
            }
        }
    }

    fn finish(&self, id: &str, error: Option<io::Error>) {
        let Some(child) = self.lock().children.remove(id) else {
            return;
        };
        self.wake_child(id);
        self.notify_activity();
        let result = match error.as_ref().map(io::Error::kind) {
            _ if error
                .as_ref()
                .and_then(|error| error.get_ref())
                .is_some_and(|error| error.is::<InteractiveSubagentImageUnsupported>()) =>
            {
                ActionResult::UnsupportedImageModel
            }
            Some(io::ErrorKind::PermissionDenied) => ActionResult::ChildUnauthorized,
            Some(io::ErrorKind::NotFound | io::ErrorKind::Unsupported) => {
                ActionResult::ChildNotResumable
            }
            _ => ActionResult::Unavailable,
        };
        for receipt in child.receipts.into_values() {
            if let Receipt::Pending(replies) = receipt {
                for reply in replies {
                    let _ = reply.send(result.clone());
                }
            }
        }
    }

    pub(super) fn cancel(&self, scope: &ActiveSession, child: &str) {
        if let Some(active) = self.lock().children.get(child)
            && active.root == scope.id
            && active.workspace == scope.workspace
        {
            active.cancellation.cancel();
        }
    }

    pub(super) fn journals(&self, scope: &ActiveSession) -> HashMap<String, TurnJournal> {
        self.lock()
            .children
            .iter()
            .filter(|(_, child)| child.root == scope.id && child.workspace == scope.workspace)
            .map(|(id, child)| (id.clone(), child.journal.clone()))
            .collect()
    }

    #[cfg(test)]
    pub(super) fn submit_message_feedback(
        &self,
        scope: &ActiveSession,
        id: &str,
        write: dshr_agent_core::DesktopFeedbackWrite,
        reply: ActionReply,
    ) -> io::Result<()> {
        let input = self
            .lock()
            .children
            .get(id)
            .filter(|child| child.workspace == scope.workspace && child.root == scope.id)
            .map(|child| child.input.clone())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no active feedback session"))?;
        let result = input.commit_message_feedback(write)?;
        thread::Builder::new()
            .name("dshr-child-feedback".into())
            .spawn(move || {
                let result = result
                    .blocking_recv()
                    .unwrap_or_else(|error| Err(io::Error::other(error)));
                let _ = reply.send(ActionResult::feedback(result));
            })?;
        Ok(())
    }

    pub(super) fn has_running_children(&self) -> bool {
        !self.lock().children.is_empty()
    }

    pub(super) fn running_count<'a>(
        &self,
        workspace: &Path,
        root: &str,
        ids: impl Iterator<Item = &'a str>,
    ) -> usize {
        let state = self.lock();
        ids.filter(|id| {
            state
                .children
                .get(*id)
                .is_some_and(|child| child.root == root && child.workspace == workspace)
        })
        .count()
    }

    pub(super) fn archive_root(
        &self,
        workspace: &Path,
        root: &str,
        stop_activity: bool,
        save: impl FnOnce() -> io::Result<WorkspaceState>,
    ) -> io::Result<Result<WorkspaceState, Vec<WorkspaceActivityItem>>> {
        let state = self.lock();
        let children = state
            .children
            .iter()
            .filter(|(_, child)| child.root == root && child.workspace == workspace);
        if !stop_activity {
            let items: Vec<_> = children
                .clone()
                .map(|(id, _)| WorkspaceActivityItem { id: id.clone() })
                .collect();
            if !items.is_empty() {
                return Ok(Err(items));
            }
        }
        let saved = save()?;
        for (_, child) in children {
            child.cancellation.cancel();
        }
        Ok(Ok(saved))
    }

    pub(super) fn archive_child_items(
        &self,
        workspace: &Path,
        root: &str,
    ) -> Vec<WorkspaceActivityItem> {
        self.lock()
            .children
            .iter()
            .filter(|(_, child)| child.root == root && child.workspace == workspace)
            .map(|(id, _)| WorkspaceActivityItem { id: id.clone() })
            .collect()
    }

    pub(super) fn shutdown(&self) -> Vec<async_channel::Receiver<()>> {
        let mut state = self.lock();
        state.closed = true;
        state
            .children
            .values()
            .map(|child| {
                child.cancellation.cancel();
                child.completion.clone()
            })
            .collect()
    }

    fn lock(&self) -> MutexGuard<'_, ChildTurnsState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

pub(super) fn registered_tools() -> BTreeSet<String> {
    let mut tools = allowed_tools();
    tools.extend(["working_directory".to_owned(), "read_image".to_owned()]);
    tools
}

pub(super) fn allowed_tools() -> BTreeSet<String> {
    let mut tools = [
        "read",
        "write",
        "edit",
        "skill",
        "load_workspace_dependencies",
        "office_render",
        "office_convert",
        "office_recalculate",
        "document_render",
        "document_convert",
        "document_recalculate",
    ]
    .map(str::to_owned)
    .into_iter()
    .collect::<BTreeSet<_>>();
    if packaged_file_search_available() {
        tools.extend(["glob".to_owned(), "grep".to_owned()]);
    }
    tools
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_updates_count_only_catalogued_children_in_the_selected_scope() -> io::Result<()> {
        let (send, activity) = async_channel::bounded(1);
        let turns = ChildTurns::default().with_activity_updates(send);
        let workspace = Path::new("workspace");
        let observe = |workspace: &Path, root, id| {
            turns.observe_native_child(
                workspace,
                root,
                id,
                Cancellation::default(),
                InteractiveInput::default(),
            )
        };
        let first = observe(workspace, "selected", "direct")?;
        assert_eq!(activity.try_recv(), Ok(()));
        let descendant = observe(workspace, "selected", "descendant")?;
        let neighbor = observe(workspace, "other", "neighbor")?;
        let outside = observe(Path::new("outside"), "selected", "foreign")?;
        assert_eq!(activity.try_recv(), Ok(()));
        let count = || {
            turns.running_count(
                workspace,
                "selected",
                ["direct", "neighbor", "foreign"].into_iter(),
            )
        };
        assert_eq!(count(), 1);
        drop(first);
        assert_eq!(activity.try_recv(), Ok(()));
        assert_eq!(count(), 0);
        drop((descendant, neighbor, outside));
        Ok(())
    }
}
