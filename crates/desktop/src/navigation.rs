use std::{io, path::PathBuf};

use crate::workspace_state::{ArchiveFilter, WorkspaceState};
use dshr_agent_core::SessionHistory;
use gpui::{Context, SharedString};

use super::{Conversation, PluginsPage, session_transcript::TranscriptRows};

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
                reopen.then(|| ArchiveFilter::load(&home).unwrap_or_default()),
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
                        archive_filter,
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
                        if let Some(filter) = archive_filter {
                            refilter |= this.archive_filter != filter;
                            this.archive_filter = filter;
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
                        if reopen
                            && let Some(entry) = this.sessions.iter().find(|entry| {
                                entry.workspace.is_dir()
                                    && !this.workspace_state.flags(&entry.id).archived
                            })
                        {
                            this.open_session(entry.workspace.clone(), entry.id.clone(), cx);
                        } else if reopen {
                            this.load_blank_session_presets(cx);
                        }
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn switch_workspace(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.can_change_selection()
            || self
                .workspace
                .as_ref()
                .is_ok_and(|current| *current == path)
        {
            return;
        }
        if let Some(entry) = self.sessions.iter().find(|entry| {
            entry.workspace == path && !self.workspace_state.flags(&entry.id).archived
        }) {
            self.open_session(path, entry.id.clone(), cx);
        } else if let Some((_, id)) = self
            .background_turns
            .keys()
            .find(|(workspace, id)| *workspace == path && !self.workspace_state.flags(id).archived)
        {
            self.open_session(path, id.clone(), cx);
        } else {
            self.new_session_in(Some(path), cx);
        }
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
            return;
        }
        self.markdown_image_preview = None;
        self.statistics_panel = None;
        self.turn_navigation = Default::default();
        if let Some(background) = self.background_turns.get(&scope) {
            if !background.ready() {
                return;
            }
            let background = self.background_turns.remove(&scope).expect("ready turn");
            let reopen_plugins = self.close_session_plugins(cx);
            self.suspend_selected_turn(cx);
            self.title_editor = None;
            self.archive_confirm = None;
            self.resume_background_turn(scope, background, cx);
            if reopen_plugins {
                self.open_plugins(PluginsPage::Session, cx);
            }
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
        let task = cx.background_executor().spawn(async move {
            let history = store.history(&workspace, &id)?;
            Ok::<_, io::Error>((workspace, id, history))
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((workspace, id, history)) => {
                        let reopen_plugins = this.close_session_plugins(cx);
                        this.suspend_selected_turn(cx);
                        this.title_editor = None;
                        this.archive_confirm = None;
                        let status = this
                            .background_results
                            .remove(&(workspace.clone(), id.clone()))
                            .and_then(|(_, status)| status);
                        this.restore(workspace, id, history, cx);
                        this.status = status;
                        if reopen_plugins {
                            this.open_plugins(PluginsPage::Session, cx);
                        }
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
        self.queue.replace(history.queued_turns);
        self.model = history.model;
        self.save_composer_text(cx);
        self.workspace = Ok(workspace);
        self.session = Ok(id);
        self.working_directory = history.working_directory;
        self.restore_continued_questions(history.continued_questions, cx);
        self.load_sidebar_titles(cx);
        self.status = None;
        self.restore_composer_text(cx);
        self.load_blank_session_presets(cx);
    }

    pub(super) fn set_permission(&mut self, preset: &SharedString, cx: &mut Context<Self>) {
        if !self.can_navigate()
            || self
                .permission
                .as_ref()
                .is_some_and(|state| state.current_value == preset.as_ref())
        {
            return;
        }
        let (Ok(store), Ok(workspace), Ok(id)) =
            (self.store(), self.workspace.as_ref(), self.session.as_ref())
        else {
            return;
        };
        let (workspace, id, preset) = (workspace.clone(), id.clone(), preset.clone());
        let children = self.child_turns.clone();
        let reopen_plugins = self.close_session_plugins(cx);
        let task = cx.background_executor().spawn(async move {
            store.set_permission_before_mode_change(&workspace, &id, &preset, |session| {
                children.close_session_shell(session)
            })
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(permission) => {
                        this.permission = Some(permission);
                        this.inherits_default_permission = false;
                        this.status = None;
                        if reopen_plugins {
                            this.open_plugins(PluginsPage::Session, cx);
                        } else {
                            this.refresh_sessions(false, cx);
                        }
                        this.restore_embedded_sidebar(cx);
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
