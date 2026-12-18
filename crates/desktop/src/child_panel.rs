use super::{
    Conversation, MessageRole, TurnScope, credential_display,
    session_transcript::{Row, TranscriptRows},
};
use crate::child_turns::ActiveSession;
use crate::compatibility_journal::{AssistantCursor, TurnJournal};
use crate::compatibility_turns::ActionResult;
use dshr_agent_core::{InputPlacement, SubmittedContent, SubmittedPrompt};
use gpui::{Context, Div, Entity, ListAlignment, ListState, div, list, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, Input, InputState};
use std::{sync::Arc, time::Duration};

pub(super) struct ChildPanel {
    observer: Option<gpui::Task<()>>,
    scope: TurnScope,
    pub(super) ticket: u64,
    active: Arc<ActiveSession>,
    child: String,
    title: String,
    pub(super) full: bool,
    pub(super) rows: Option<TranscriptRows>,
    list: ListState,
    input: Entity<InputState>,
    continuable: bool,
    pub(super) running: bool,
    submitting: bool,
    error: Option<String>,
}

#[cfg(test)]
impl ChildPanel {
    pub(super) fn ready_to_send(&self) -> bool {
        self.continuable && !self.submitting && self.error.is_none()
    }
}

impl Conversation {
    #[cfg(test)]
    pub(super) fn test_child_message(&mut self, message: &str, cx: &mut Context<Self>) {
        let panel = self.child_panel.as_ref().unwrap();
        panel
            .input
            .update(cx, |input, cx| input.set_text(message.to_owned(), cx));
        self.submit_child(panel.ticket, InputPlacement::Queue, cx);
    }

    pub(super) fn stop_child(&mut self, ticket: u64, cx: &mut Context<Self>) {
        let turns = self.child_turns.clone();
        if let Some(panel) = self.child_view(ticket) {
            turns.cancel(&panel.active, &panel.child);
            cx.notify();
        }
    }

    fn child_view(&mut self, ticket: u64) -> Option<&mut ChildPanel> {
        let panel = self.child_panel.as_ref()?;
        if self.closing
            || panel.ticket != ticket
            || !self.is_turn_scope(&panel.scope)
            || self.workspace_state.flags(&panel.scope.1).archived
        {
            return None;
        }
        self.child_panel.as_mut()
    }

    pub(super) fn show_child(
        &mut self,
        scope: &TurnScope,
        parent: String,
        child: String,
        mode: &'static str,
        full: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_session_plugins()
            || !self.is_turn_scope(scope)
            || self.workspace_state.flags(&scope.1).archived
        {
            return;
        }
        let Ok(store) = self.store() else { return };
        let active = Arc::new(ActiveSession {
            store,
            workspace: scope.0.clone(),
            id: scope.1.clone(),
        });
        self.close_documents(cx);
        self.embedded_sidebar.update(cx, |view, _| view.hide(false));
        self.embedded_plugin_page = None;
        let ticket = super::next_hosted_text_id();
        self.child_panel = Some(ChildPanel {
            observer: None,
            scope: scope.clone(),
            active: active.clone(),
            child: child.clone(),
            ticket,
            title: child.clone(),
            full,
            rows: None,
            running: false,
            submitting: false,
            error: None,
            continuable: false,
            list: ListState::new(0, ListAlignment::Bottom, px(500.)),
            input: cx.new(|cx| InputState::new(cx).with_placeholder("给子智能体发送消息")),
        });
        cx.notify();
        let children = self.child_turns.clone();
        let updates = children.watch_child(&child);
        let observer = cx.spawn(async move |owner, cx| {
            let mut previous: Option<(TurnJournal, u64)> = None;
            let mut cursor = AssistantCursor::default();
            let mut next = None;
            loop {
                if !owner
                    .update(cx, |this, _| this.child_view(ticket).is_some())
                    .unwrap_or(false)
                {
                    break;
                }
                let live = children.journals(&active).remove(&child);
                let revision = live.as_ref().map(TurnJournal::revision);
                let changed = match (&previous, &live) {
                    (Some((old, n)), Some(new)) => !old.same_feed(new) || Some(*n) != revision,
                    (None, None) => true,
                    _ => true,
                };
                if changed {
                    let target = active.clone();
                    let id = child.clone();
                    let from = parent.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            target
                                .store
                                .subagent_history(&target.workspace, &target.id, &from, &id)
                        })
                        .await;
                    if result
                        .as_ref()
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
                    {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        continue;
                    }
                    let ok = owner
                        .update(cx, |this, cx| {
                            let Some(panel) = this.child_view(ticket) else {
                                return false;
                            };
                            let Ok((history, hint)) = result else {
                                panel.rows = None;
                                panel.running = false;
                                panel.continuable = false;
                                panel.error = Some("无法读取当前会话下的子智能体。".into());
                                cx.notify();
                                return false;
                            };
                            next = Some(history.through_seq.map_or(0, |seq| seq as usize + 1));
                            panel.title = hint["label"].as_str().unwrap_or(&child).to_owned();
                            panel.continuable = mode == "continuable" && hint["mode"] == mode;
                            panel.running = live.is_some();
                            let rows = TranscriptRows::restore(&history);
                            panel.list.reset(rows.len());
                            panel.rows = Some(rows);
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !ok {
                        break;
                    }
                    cursor = AssistantCursor::default();
                    previous = live.clone().zip(revision);
                }
                while let Some(journal) = &live
                    && let Some(batch) = journal.take_assistant(&mut cursor, next.unwrap_or(0))
                {
                    let _ = owner.update(cx, |this, cx| {
                        let Some(panel) = this.child_view(ticket) else {
                            return;
                        };
                        let Some(rows) = &mut panel.rows else { return };
                        batch.replay(|delta| {
                            rows.delta((&delta).into());
                        });
                        panel.list.reset(rows.len());
                        cx.notify();
                    });
                }
                if updates.recv().await.is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
            }
        });
        self.child_panel.as_mut().unwrap().observer = Some(observer);
    }

    fn submit_child(&mut self, ticket: u64, placement: InputPlacement, cx: &mut Context<Self>) {
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        let turns = self.child_turns.clone();
        let Some(panel) = self.child_view(ticket) else {
            return;
        };
        if !panel.continuable || panel.submitting {
            return;
        }
        let text = panel.input.read(cx).text().to_string();
        if text.trim().is_empty() {
            return;
        }
        let Ok(request_id) = dshr_agent_core::new_id() else {
            return;
        };
        let active = panel.active.clone();
        let child = panel.child.clone();
        let prompt = SubmittedPrompt {
            request_id,
            client_time_zone: None,
            content: vec![SubmittedContent::Text { text: text.clone() }],
        };
        panel.submitting = true;
        panel.error = None;
        cx.notify();
        let (send, recv) = std::sync::mpsc::channel();
        cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .spawn(async move {
                    turns.submit(&home, &active, child, prompt, placement, send);
                })
                .await;
            loop {
                let reply = recv.try_recv();
                let waiting = owner
                    .update(cx, |this, cx| {
                        let Some(panel) = this.child_view(ticket) else {
                            return false;
                        };
                        match reply {
                            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
                            Ok(ActionResult::ChildPrompt(_)) => {
                                if panel.input.read(cx).text().as_ref() == text {
                                    panel
                                        .input
                                        .update(cx, |input, cx| input.set_text(String::new(), cx));
                                }
                            }
                            _ => panel.error = Some("子智能体未接受消息，请检查会话状态。".into()),
                        }
                        panel.submitting = false;
                        cx.notify();
                        false
                    })
                    .unwrap_or(false);
                if !waiting {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn child_sidebar(&self, cx: &Context<Self>) -> Option<Div> {
        let panel = self
            .child_panel
            .as_ref()
            .filter(|p| self.is_turn_scope(&p.scope))?;
        let ticket = panel.ticket;
        let colors = &cx.theme().colors;
        let owner = cx.entity();
        let transcript =
            list(panel.list.clone(), move |index, _, cx| {
                let this = owner.read(cx);
                let Some(row) = this
                    .child_panel
                    .as_ref()
                    .filter(|p| p.ticket == ticket)
                    .and_then(|panel| panel.rows.as_ref()?.get(index))
                else {
                    return div().into_any_element();
                };
                let colors = &cx.theme().colors;
                let body = div()
                    .w_full()
                    .min_w_0()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .flex()
                    .flex_col()
                    .gap_1();
                match row {
                    Row::Message(message) => {
                        let user = message.role == MessageRole::User;
                        let compact = message.attachments.len() > 1;
                        body.children(message.attachments.iter().enumerate().map(|(i, item)| {
                            item.render(i, this.data_home.as_deref().ok(), compact)
                        }))
                        .child(if user {
                            let text = if this.ui_preferences.mask_credentials {
                                credential_display::mask_text(&message.text)
                            } else {
                                message.text.clone()
                            };
                            div()
                                .rounded_lg()
                                .bg(colors.secondary)
                                .px_3()
                                .py_2()
                                .child(text)
                                .into_any_element()
                        } else {
                            message.markdown.render(&message.text, index, 14., cx)
                        })
                        .into_any_element()
                    }
                    Row::Reasoning { text, markdown, .. } => body
                        .text_color(colors.muted_foreground)
                        .child(markdown.render(text, index, 14., cx))
                        .into_any_element(),
                    Row::Tool(tool) => {
                        let block = tool.hosted_block(None);
                        let name = block["name"].as_str().unwrap_or("工具");
                        let result = block["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        body.text_color(colors.muted_foreground)
                            .child(format!("工具 · {name}"))
                            .when(!result.is_empty(), |row| row.child(result))
                            .into_any_element()
                    }
                    Row::TurnFailure { failure, .. } => {
                        body.child(failure.message.clone()).into_any_element()
                    }
                    _ => div().into_any_element(),
                }
            })
            .flex_1()
            .min_h_0();
        Some(
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .border_l_1()
                .border_color(colors.border)
                .bg(colors.background)
                .when(panel.full, |pane| pane.flex_1())
                .when(!panel.full, |pane| pane.w(px(420.)).flex_shrink_0())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(panel.title.clone()),
                        )
                        .when(panel.running, |line| {
                            line.child(Button::new("child-stop").small().label("停止").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.stop_child(ticket, cx);
                                }),
                            ))
                        })
                        .child(
                            Button::new("child-expand")
                                .small()
                                .ghost()
                                .label(if panel.full { "侧栏" } else { "展开" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(panel) = this.child_view(ticket) {
                                        panel.full = !panel.full;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("child-back")
                                .small()
                                .ghost()
                                .label(if panel.full { "返回会话" } else { "关闭" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.child_view(ticket).is_some() {
                                        this.child_panel = None;
                                        this.dismiss_plugin_panel(cx);
                                    }
                                })),
                        ),
                )
                .when(panel.rows.is_none() && panel.error.is_none(), |pane| {
                    pane.child(div().p_4().child("正在读取子会话…"))
                })
                .child(transcript)
                .when_some(panel.error.clone(), |pane, error| {
                    pane.child(div().p_2().text_sm().child(error))
                })
                .when(panel.continuable, |pane| {
                    pane.child(
                        div()
                            .flex()
                            .flex_col()
                            .p_2()
                            .gap_2()
                            .child(Input::new(&panel.input))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .justify_end()
                                    .when(panel.running && !panel.submitting, |line| {
                                        line.child(
                                            Button::new("child-steer")
                                                .small()
                                                .label("立即引导")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.submit_child(
                                                        ticket,
                                                        InputPlacement::Steer,
                                                        cx,
                                                    )
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("child-send")
                                            .small()
                                            .label(if panel.submitting {
                                                "发送中…"
                                            } else if panel.running {
                                                "排队发送"
                                            } else {
                                                "发送"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.submit_child(ticket, InputPlacement::Queue, cx)
                                            })),
                                    ),
                            ),
                    )
                })
                .when(!panel.continuable && panel.rows.is_some(), |pane| {
                    pane.child(
                        div()
                            .p_3()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child("此子会话仅供查看"),
                    )
                }),
        )
    }
}
