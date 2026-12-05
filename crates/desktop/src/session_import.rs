use std::{path::PathBuf, sync::Arc};

use dshr_agent_core::{Cancellation, OfficialSessions};
use gpui::{Context, Div, PathPromptOptions, SharedString, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, Button, Select};

use super::{Conversation, folder_label};

pub(super) struct ImportSelection {
    folder: PathBuf,
    source: Arc<OfficialSessions>,
    selected: Option<SharedString>,
}

pub(super) struct ImportJob {
    pub(super) cancel: Cancellation,
    pub(super) completion: async_channel::Receiver<()>,
}

impl Conversation {
    pub(super) fn select_official_data(&mut self, cx: &mut Context<Self>) {
        if !self.can_navigate() {
            return;
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择官方 DSH 数据目录".into()),
        });
        self.choosing_workspace = true;
        self.import_selection = None;
        cx.notify();
        let background = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            let paths = paths.await;
            let result = view
                .update(cx, |this, cx| {
                    this.choosing_workspace = false;
                    if this.closing {
                        return None;
                    }
                    let folder = match paths {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        Ok(Err(error)) => {
                            this.status = Some(error.to_string());
                            None
                        }
                        _ => None,
                    };
                    if folder.is_some() {
                        this.loading = true;
                        this.status = Some("正在读取官方会话目录…".into());
                    }
                    cx.notify();
                    folder
                })
                .ok()
                .flatten();
            let Some(folder) = result else {
                return;
            };
            let (folder, source) = background
                .spawn(async move {
                    let source = OfficialSessions::scan(&folder, &home);
                    (folder, source)
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                this.status = match source {
                    Ok(source) if !source.sessions.is_empty() => {
                        let selected = (source.sessions.len() == 1)
                            .then(|| SharedString::from(source.sessions[0].id.clone()));
                        this.import_selection = Some(ImportSelection {
                            folder,
                            source: Arc::new(source),
                            selected,
                        });
                        None
                    }
                    Ok(_) => Some("该目录中没有可导入的工作区会话。".into()),
                    Err(error) => Some(format!("无法读取官方会话：{error}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn import_selected_session(&mut self, cx: &mut Context<Self>) {
        if !self.can_navigate() {
            return;
        }
        let Some(selection) = &self.import_selection else {
            return;
        };
        let Some(id) = &selection.selected else {
            return;
        };
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        let id = id.to_string();
        let source = selection.source.clone();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let (done, completion) = async_channel::bounded(1);
        self.import_job = Some(ImportJob { cancel, completion });
        self.loading = true;
        self.status = Some("正在导入会话副本…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = source.import(&home, &id, &worker_cancel);
            drop(done);
            result
        });
        cx.spawn(async move |view, cx| {
            let outcome = task.await;
            let _ = view.update(cx, |this, cx| {
                this.import_job = None;
                this.loading = false;
                if this.closing {
                    return;
                }
                match outcome {
                    Ok(outcome) => {
                        this.import_selection = None;
                        this.refresh_sessions(false, cx);
                        this.open_session(outcome.session.workspace, outcome.session.id, cx);
                        if outcome.copied == 0 {
                            this.status = Some("相同的会话副本已存在。".into());
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                        this.status = Some("已取消导入。".into())
                    }
                    Err(error) => this.status = Some(format!("无法导入会话：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn import_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let selection = self.import_selection.as_ref()?;
        let colors = cx.theme().colors.clone();
        let busy = self.import_job.is_some();
        let mut picker = Select::new("official-import-id")
            .placeholder("选择会话")
            .value(selection.selected.clone())
            .disabled(busy)
            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                if let Some(selection) = &mut this.import_selection {
                    selection.selected = Some(value.clone());
                }
                cx.notify();
            }));
        for session in &selection.source.sessions {
            picker = picker.option(
                session.id.clone(),
                format!("{} · {}", folder_label(&session.workspace), session.id),
            );
        }
        Some(
            div()
                .mx_auto()
                .w_full()
                .max_w(gpui::px(780.))
                .px_5()
                .py_2()
                .child(
                    div()
                        .border_1()
                        .border_color(colors.border)
                        .rounded_md()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_sm().child("导入官方会话副本"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .truncate()
                                .child(selection.folder.display().to_string()),
                        )
                        .child(picker)
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .justify_end()
                                .child(
                                    Button::new("close-session-import")
                                        .label("取消")
                                        .ghost()
                                        .small()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(job) = &this.import_job {
                                                job.cancel.cancel();
                                            } else {
                                                this.import_selection = None;
                                                this.status = None;
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("copy-official-session")
                                        .label(if busy {
                                            "正在导入…"
                                        } else {
                                            "导入副本"
                                        })
                                        .small()
                                        .disabled(
                                            busy || selection.selected.is_none()
                                                || !self.can_navigate(),
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.import_selected_session(cx)
                                        })),
                                ),
                        ),
                ),
        )
    }
}
