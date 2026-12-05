use std::io;

use dshr_agent_core::SessionTitle;
use gpui::{
    App, Context, Div, Entity, FontWeight, KeyBinding, Subscription, Window, div, prelude::*, px,
};
use rok_ui::prelude::{ActiveTheme, Button, IconName, Input, InputEvent, InputState};

use super::Conversation;

gpui::actions!(dshr_session_title, [RenameSession, CancelTitleEdit]);

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([
        KeyBinding::new("secondary-alt-g", RenameSession, Some("DshrConversation")),
        KeyBinding::new(
            "escape",
            CancelTitleEdit,
            Some("DshrSessionTitle > RokUiInput"),
        ),
    ]);
}

pub(super) struct TitleEditor {
    input: Entity<InputState>,
    request_focus: bool,
    _submit: Subscription,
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
            sessions
                .into_iter()
                .filter_map(|id| {
                    let title = store.title(&workspace, &id).ok().flatten()?;
                    Some((id, title))
                })
                .collect::<Vec<_>>()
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

    fn can_rename_title(&self) -> bool {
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
        if !self.can_rename_title() || self.title_editor.is_some() {
            return;
        }
        let title = self
            .session
            .as_ref()
            .ok()
            .and_then(|id| self.title_for(id))
            .unwrap_or_default()
            .to_owned();
        let input = cx.new(|cx| InputState::new(cx).with_placeholder("会话名称"));
        input.update(cx, |input, cx| input.set_text(title, cx));
        let submit = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Submitted(_)) {
                this.save_title(cx);
            }
        });
        self.title_editor = Some(TitleEditor {
            input,
            request_focus: true,
            _submit: submit,
        });
        cx.notify();
    }

    fn save_title(&mut self, cx: &mut Context<Self>) {
        if !self.can_rename_title() {
            return;
        }
        let (Some(editor), Ok(store), Ok(home), Ok(workspace), Ok(id)) = (
            &self.title_editor,
            self.store(),
            &self.data_home,
            &self.workspace,
            &self.session,
        ) else {
            return;
        };
        let title = editor.input.read(cx).text().to_string();
        let (home, workspace, id) = (home.clone(), workspace.clone(), id.clone());
        self.loading = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let limit = crate::ui_preferences::UiPreferences::load(&home)?
                .max_title_bytes
                .ok_or_else(|| io::Error::other("当前配置未启用会话标题服务。"))?;
            let saved = store.rename(&workspace, &id, &title, limit)?;
            Ok::<_, io::Error>((id, saved))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((id, title)) => {
                        this.record_title(&id, Some(title));
                        if let Some(journal) = this.current_session_journal() {
                            journal.refresh();
                        }
                        this.title_editor = None;
                        this.status = None;
                    }
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                        this.status = Some("会话名称必须包含可显示字符。".into());
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn session_title_row(
        &mut self,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let row = div().flex().items_center().gap_2().min_w_0();
        if let Some(editor) = &mut self.title_editor {
            if std::mem::take(&mut editor.request_focus) {
                let focus = editor.input.read(cx).focus_handle_ref().clone();
                window.on_next_frame(move |window, _| window.focus(&focus));
            }
            let cancel = cx.listener(|this, _, _, cx| {
                if !this.loading {
                    this.title_editor = None;
                    cx.notify();
                }
            });
            return row
                .key_context("DshrSessionTitle")
                .on_action(cx.listener(|this, _: &CancelTitleEdit, _, cx| {
                    if !this.loading {
                        this.title_editor = None;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .w(px(260.))
                        .min_w(px(112.))
                        .child(Input::new(&editor.input)),
                )
                .child(
                    Button::new("save-session-title")
                        .label("保存")
                        .small()
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.save_title(cx))),
                )
                .child(
                    Button::new("cancel-session-rename")
                        .label("取消")
                        .small()
                        .ghost()
                        .disabled(self.loading)
                        .on_click(cancel),
                );
        }
        row.child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(title),
        )
        .when(self.can_rename_title(), |row| {
            row.child(
                Button::new("rename-session")
                    .icon(IconName::Pencil)
                    .tooltip("重命名会话")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.begin_title_edit(cx))),
            )
        })
        .children(
            self.agent_preset
                .as_ref()
                .filter(|_| self.agent_preset_locked)
                .map(|(_, label)| {
                    let colors = &cx.theme().colors;
                    div()
                        .flex()
                        .items_center()
                        .h(px(22.))
                        .px_1()
                        .rounded_sm()
                        .bg(colors.muted)
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .flex_shrink_0()
                        .max_w(px(180.))
                        .child(div().truncate().child(label.clone()))
                }),
        )
    }
}
