use std::{
    env, io,
    path::{Path, PathBuf},
};

use crate::workspace_state::{WorkspaceFolders, WorkspaceState, same_workspace};
use dshr_agent_core::SessionHistory;
use gpui::Context;

use super::{Conversation, session_transcript::TranscriptRows};

pub(super) fn default_workspace() -> io::Result<PathBuf> {
    let cwd = env::current_dir()?;
    if let Ok(executable) = env::current_exe()
        && executable
            .parent()
            .is_some_and(|parent| same_workspace(parent, &cwd))
        && let Some(target) = cwd.parent()
        && target.ends_with("target")
        && let Some(root) = target.parent()
        && root.join("Cargo.toml").is_file()
    {
        return Ok(root.to_owned());
    }
    Ok(cwd)
}

impl Conversation {
    pub(super) fn refresh_sessions(&mut self, reopen: bool, cx: &mut Context<Self>) {
        let store = match self.store() {
            Ok(store) => store,
            Err(error) => {
                self.status = Some(error.to_string());
                return;
            }
        };
        let home = self
            .data_home
            .as_ref()
            .expect("session store resolves its data home")
            .clone();
        let task = cx.background_executor().spawn(async move {
            Ok::<_, io::Error>((
                store.list()?,
                WorkspaceState::load(&home)?,
                crate::model_preferences::load(&home),
                reopen
                    .then(|| crate::ui_preferences::UiPreferences::load(&home).ok())
                    .flatten(),
                crate::delegation_preferences::menu(&home).ok(),
                reopen.then(|| {
                    crate::workspace_state::SidebarPreferences::load(&home).unwrap_or_default()
                }),
                reopen.then(|| WorkspaceFolders::load(&home)),
            ))
        });
        if reopen {
            self.loading = true;
        }
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if reopen {
                    this.loading = false;
                }
                match result {
                    Ok((
                        sessions,
                        workspace_state,
                        default_model,
                        ui_preferences,
                        preset_menu,
                        sidebar_preferences,
                        folders,
                    )) => {
                        this.sessions = sessions;
                        if let Some(preset_menu) = preset_menu {
                            this.preset_menu = preset_menu;
                        }
                        let mut refilter = false;
                        if workspace_state.revision() >= this.workspace_state.revision() {
                            refilter = this.workspace_state.archived_changed(&workspace_state);
                            this.workspace_state = workspace_state;
                        }
                        if let Some(preferences) = sidebar_preferences {
                            refilter |= this.archive_filter != preferences.archive_filter;
                            this.archive_filter = preferences.archive_filter;
                            this.react_workspace.view_preferences = preferences.view;
                        }
                        if refilter {
                            this.start_session_search(cx);
                        }
                        if let Some(settings) = ui_preferences {
                            this.apply_ui_preferences(settings, cx);
                        }
                        if let Ok(model) = default_model {
                            this.default_model = model;
                        }
                        if this.permission.is_none() {
                            this.load_default_permission();
                        }
                        if let Some(folders) = folders {
                            match folders {
                                Ok(folders) => this.workspace_folders = folders,
                                Err(error) => {
                                    this.status = Some(format!("无法读取工作区列表：{error}"))
                                }
                            }
                            let selected = this
                                .workspace_folders
                                .selected
                                .as_ref()
                                .filter(|path| path.is_dir());
                            let fallback = this.workspace.as_ref().ok();
                            let workspace = selected.or(fallback);
                            if let Some(entry) = this.sessions.iter().find(|entry| {
                                workspace.is_some_and(|path| same_workspace(path, &entry.workspace))
                                    && !this.workspace_state.flags(&entry.id).archived
                            }) {
                                this.open_session(entry.workspace.clone(), entry.id.clone(), cx);
                            } else {
                                if let Some(selected) = selected {
                                    this.workspace = Ok(selected.clone());
                                }
                            }
                        }
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn activate_workspace(&mut self, workspace: PathBuf) {
        if !self
            .workspace_folders
            .selected
            .as_ref()
            .is_some_and(|selected| same_workspace(selected, &workspace))
        {
            let previous = self.workspace.as_ref().ok().map(PathBuf::as_path);
            let saved = self
                .data_home
                .as_ref()
                .map_err(super::copy_io_error)
                .and_then(|home| WorkspaceFolders::save_selection(home, previous, &workspace));
            match saved {
                Ok(folders) => self.workspace_folders = folders,
                Err(error) => {
                    if let Some(previous) = previous {
                        self.workspace_folders.remember(previous);
                    }
                    self.workspace_folders.remember(&workspace);
                    self.status = Some(format!("无法保存工作区列表：{error}"));
                }
            }
        }
        self.workspace = Ok(workspace);
    }

    pub(super) fn workspace_paths(&self) -> Vec<PathBuf> {
        let paths = self
            .workspace_folders
            .paths
            .iter()
            .chain(self.workspace.as_ref().ok())
            .chain(self.sessions.iter().map(|entry| &entry.workspace))
            .chain(self.background_turns.keys().map(|(path, _)| path));
        let mut folders = WorkspaceFolders::default();
        for path in paths {
            if !self.workspace_folders.is_removed(path) {
                folders.remember(path);
            }
        }
        self.workspace_folders.order_paths(&mut folders.paths);
        folders.paths
    }

    pub(super) fn workspace_title(&self, path: &Path) -> String {
        self.workspace_folders
            .title(path)
            .map(str::to_owned)
            .unwrap_or_else(|| super::folder_label(path))
    }

    pub(super) fn workspace_expanded(&self, path: &Path) -> bool {
        self.workspace_folders.expanded(path).unwrap_or_else(|| {
            self.workspace
                .as_ref()
                .is_ok_and(|current| same_workspace(current, path))
        })
    }

    pub(super) fn set_workspace_expanded(
        &mut self,
        path: &Path,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        match self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .and_then(|home| WorkspaceFolders::save_expansion(home, path, expanded))
        {
            Ok(folders) => self.workspace_folders = folders,
            Err(error) => self.status = Some(format!("无法保存工作区展开状态：{error}")),
        }
        cx.notify();
    }

    pub(super) fn create_workspace_session(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.can_change_selection() {
            return;
        }
        if !path.is_dir() {
            self.status = Some(format!("工作区不可用：{}", path.display()));
            cx.notify();
            return;
        }
        if self.workspace_folders.is_removed(&path)
            && let Ok(home) = &self.data_home
            && let Ok(folders) = WorkspaceFolders::restore_workspace(home, &path)
        {
            self.workspace_folders = folders;
        }
        self.new_session_in(Some(path.clone()), cx);
        self.set_workspace_expanded(&path, true, cx);
    }

    pub(super) fn start_sidebar_draft(
        &mut self,
        preset: String,
        prompt: String,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.workspace.as_ref().ok().cloned() else {
            self.status = Some("请先选择工作区".into());
            cx.notify();
            return;
        };
        if !path.is_dir() {
            self.status = Some(format!("工作区不可用：{}", path.display()));
            cx.notify();
            return;
        }
        let previous = self.session.as_ref().ok().cloned();
        let reuse = previous.is_some()
            && self.is_blank_conversation()
            && !self.turn_started
            && self
                .agent_preset
                .as_ref()
                .is_none_or(|(id, _)| id == &preset);
        if !reuse {
            self.create_workspace_session(path, cx);
            if self.session.as_ref().ok() == previous.as_ref() {
                return;
            }
        }
        self.restore_agent_preset(Some(preset));
        let mut draft = if append {
            self.composer_draft(cx)
        } else {
            Default::default()
        };
        let mut text = draft.text().to_owned();
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&prompt);
        draft.reconcile(&text);
        self.composer_text = draft;
        self.composer
            .update(cx, |input, cx| input.set_text(text, cx));
        self.save_composer_text(cx);
        cx.notify();
    }

    pub(super) fn open_session(&mut self, workspace: PathBuf, id: String, cx: &mut Context<Self>) {
        let scope = (workspace.clone(), id.clone());
        if !self.can_change_selection() {
            return;
        }
        if self.workspace_state.flags(&id).archived {
            self.status = Some("请先取消归档。".into());
            cx.notify();
            return;
        }
        if self.is_turn_scope(&scope) {
            self.session_switch_generation = self.session_switch_generation.wrapping_add(1);
            return;
        }
        if let Some(background) = self.background_turns.get(&scope) {
            if !background.ready() {
                return;
            }
            let background = self.background_turns.remove(&scope).expect("ready turn");
            self.markdown_image_preview = None;
            self.statistics_panel = None;
            self.turn_navigation = Default::default();
            self.close_session_plugins(cx);
            self.suspend_selected_turn(cx);
            self.title_editor = None;
            self.archive_confirm = None;
            self.resume_background_turn(scope, background, cx);
            self.restore_embedded_sidebar(cx);
            cx.notify();
            return;
        }
        let store = match self.store() {
            Ok(store) => store,
            Err(error) => {
                self.status = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.session_switch_generation = self.session_switch_generation.wrapping_add(1);
        let generation = self.session_switch_generation;
        let task = cx.background_executor().spawn(async move {
            let history = store.history(&workspace, &id)?;
            Ok::<_, io::Error>((workspace, id, history))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.session_switch_generation != generation || this.closing {
                    return;
                }
                match result {
                    Ok((workspace, id, history)) => {
                        this.markdown_image_preview = None;
                        this.statistics_panel = None;
                        this.turn_navigation = Default::default();
                        this.close_session_plugins(cx);
                        this.suspend_selected_turn(cx);
                        this.title_editor = None;
                        this.archive_confirm = None;
                        let status = this
                            .background_results
                            .remove(&(workspace.clone(), id.clone()))
                            .and_then(|(_, status)| status);
                        this.status = status;
                        this.restore(workspace, id, history, cx);
                        this.restore_embedded_sidebar(cx);
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn restore(
        &mut self,
        workspace: PathBuf,
        id: String,
        history: SessionHistory,
        cx: &mut Context<Self>,
    ) {
        self.session_switch_generation = self.session_switch_generation.wrapping_add(1);
        self.messages = TranscriptRows::restore(&history);
        self.retryable_failure = history.retryable_failure;
        self.restore_permission(&history);
        self.agent_preset_locked = history.agent_preset_locked;
        self.restore_agent_preset(history.agent_preset);
        self.goal = history.goal;
        self.plan = history.plan;
        self.plan_seq = history.through_seq;
        self.todos = super::composer_todos::ComposerTodos::default();
        self.todos.rows = history.todos;
        self.save_pending_question_drafts(cx);
        self.questions.clear();
        self.record_title(&id, history.title);
        self.reset_transcript();
        self.queue = super::composer_queue::ComposerQueue::default();
        self.queue
            .restore(history.queued_turns, history.queued_steps);
        self.model = history.model;
        self.save_composer_text(cx);
        self.activate_workspace(workspace);
        self.session = Ok(id);
        self.working_directory = history.working_directory;
        self.restore_continued_questions(history.continued_questions, cx);
        self.load_sidebar_titles(cx);
        self.restore_composer_text(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn open_session_keeps_loading_false_and_supersedes_pending_switch() -> io::Result<()> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("dshr-nav-test-{nanos}"));
        let home = root.join("home");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace)?;

        gpui::Application::headless().run(move |app| {
            rok_ui::init(app);
            let desktop =
                app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace.clone()), cx));
            desktop.update(app, |this, cx| {
                let start = this.session_switch_generation;
                let current = this.session.as_ref().unwrap().clone();

                // Kick off switch to A: must not flip self.loading.
                this.open_session(workspace.clone(), "session-a".into(), cx);
                assert!(!this.loading);
                let after_a = this.session_switch_generation;
                assert_ne!(after_a, start);

                // Re-selecting current session cancels the pending switch to A.
                this.open_session(workspace.clone(), current, cx);
                let after_current = this.session_switch_generation;
                assert_ne!(after_current, after_a);

                // Opening B supersedes again without toggling self.loading.
                this.open_session(workspace, "session-b".into(), cx);
                assert!(!this.loading);
                assert_ne!(this.session_switch_generation, after_current);
            });
            app.quit();
        });
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }
}
