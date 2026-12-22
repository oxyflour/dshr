use std::io;

use dshr_agent_core::SessionTitle;
use gpui::{App, Context, KeyBinding};

use super::{Conversation, TurnScope};

gpui::actions!(dshr_session_title, [RenameSession]);

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([KeyBinding::new(
        "secondary-alt-g",
        RenameSession,
        Some("DshrConversation && !HostedShortcuts"),
    )]);
}

pub(super) struct TitleEditor {
    pub(super) scope: TurnScope,
    pub(super) ticket: u64,
    pub(super) title: String,
}

impl Conversation {
    pub(super) fn title_for(&self, id: &str) -> Option<&str> {
        self.titles.get(id).map(|saved| saved.title.as_str())
    }

    pub(super) fn display_title(&self, id: &str) -> &str {
        if self.session.as_deref().is_ok_and(|active| active == id) && !self.agent_preset_locked {
            return "新会话";
        }
        self.title_for(id).unwrap_or("未命名")
    }

    pub(super) fn record_title(&mut self, id: &str, title: Option<SessionTitle>) {
        if let Some(saved) = title
            && self.titles.get(id).is_none_or(|seen| seen.seq < saved.seq)
        {
            self.titles.insert(id.to_owned(), saved);
        }
    }

    pub(super) fn load_sidebar_titles(&self, cx: &mut Context<Self>) {
        let (Ok(store), Ok(workspace)) = (self.store(), &self.workspace) else {
            return;
        };
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|entry| &entry.workspace == workspace && !self.titles.contains_key(&entry.id))
            .map(|entry| entry.id.clone())
            .collect();
        if sessions.is_empty() {
            return;
        }
        let workspace = workspace.clone();
        let task = cx.background_executor().spawn(async move {
            if sessions.len() <= 4 {
                return sessions
                    .into_iter()
                    .filter_map(|id| {
                        let title = store.title(&workspace, &id).ok().flatten()?;
                        Some((id, title))
                    })
                    .collect::<Vec<_>>();
            }
            let workers = sessions.len().min(4);
            let chunk_size = sessions.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let handles: Vec<_> = sessions
                    .chunks(chunk_size)
                    .map(|chunk| {
                        let store = &store;
                        let workspace = &workspace;
                        scope.spawn(move || {
                            chunk
                                .iter()
                                .filter_map(|id| {
                                    let title = store.title(workspace, id).ok().flatten()?;
                                    Some((id.clone(), title))
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().unwrap_or_default())
                    .collect::<Vec<_>>()
            })
        });
        cx.spawn(async move |view, cx| {
            let titles = task.await;
            if !titles.is_empty() {
                let _ = view.update(cx, |this, cx| {
                    for (id, title) in titles {
                        this.record_title(&id, Some(title));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn can_rename_title(&self) -> bool {
        self.can_navigate()
            && self.ui_preferences.max_title_bytes.is_some()
            && self.sessions.iter().any(|entry| {
                self.session.as_ref().is_ok_and(|id| id == &entry.id)
                    && self
                        .workspace
                        .as_ref()
                        .is_ok_and(|workspace| workspace == &entry.workspace)
            })
    }

    pub(super) fn begin_title_edit(&mut self, cx: &mut Context<Self>) {
        if !self.can_rename_title() || self.title_editor.is_some() || self.archive_confirm.is_some()
        {
            return;
        }
        if !self.can_host_workspace_dialog() {
            self.status = Some("无法打开原包改名表单。".into());
            cx.notify();
            return;
        }
        let Some(scope) = self.selected_scope() else {
            return;
        };
        let title = self.title_for(&scope.1).unwrap_or_default().to_owned();
        self.title_editor = Some(TitleEditor {
            scope,
            ticket: self.next_workspace_ticket(),
            title,
        });
        cx.notify();
    }

    pub(super) fn save_hosted_title(
        &mut self,
        scope: TurnScope,
        title: String,
        done: impl FnOnce(Option<String>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.can_rename_title() || !self.is_turn_scope(&scope) {
            done(Some("当前会话无法重命名。".into()));
            return;
        }
        let (Ok(store), Ok(home)) = (self.store(), &self.data_home) else {
            done(Some("无法读取会话存储。".into()));
            return;
        };
        let home = home.clone();
        let (workspace, id) = scope.clone();
        self.loading = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let limit = crate::ui_preferences::UiPreferences::load(&home)?
                .max_title_bytes
                .ok_or_else(|| io::Error::other("当前配置未启用会话标题服务。"))?;
            store.rename(&workspace, &id, &title, limit)
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                let error = match result {
                    Ok(title) => {
                        this.record_title(&scope.1, Some(title));
                        if this.is_turn_scope(&scope) {
                            this.status = None;
                        }
                        None
                    }
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                        Some("会话名称必须包含可显示字符。".into())
                    }
                    Err(error) => Some(error.to_string()),
                };
                done(error);
                cx.notify();
            });
        })
        .detach();
    }
}
