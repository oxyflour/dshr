use std::{io, sync::mpsc};

use dshr_agent_core::{
    InteractiveInput, PlanCommand, PlanCommandReceipt, PlanReviewDecision, PlanReviewRequest,
    PlanStatus, SubmittedContent, SubmittedPrompt,
};
use gpui::{Context, Div, Entity, FontWeight, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, InputState, Textarea};

use crate::{
    compatibility_turns::{ActionReply, ActionResult},
    delegation_preferences,
};

use super::{Conversation, Message, composer_attachments::NativeDraft, markdown_view::Markdown};

pub(super) struct PlanReview {
    pub(super) request: PlanReviewRequest,
    reply: mpsc::Sender<PlanReviewDecision>,
    feedback: Entity<InputState>,
    markdown: Markdown,
}

impl Conversation {
    pub(super) fn plan_available(&self) -> bool {
        self.data_home.as_ref().is_ok_and(|home| {
            delegation_preferences::plan_section(
                home,
                self.command_preset(),
                self.agent_preset_locked,
            )
            .is_ok_and(|section| section.is_some())
        })
    }

    pub(super) fn send_plan_command(
        &mut self,
        line: &str,
        raw_input: &str,
        submitted: Option<SubmittedPrompt>,
        cx: &mut Context<Self>,
    ) {
        let attachments = submitted
            .into_iter()
            .flat_map(|prompt| prompt.content)
            .filter(|part| !matches!(part, SubmittedContent::Text { .. }))
            .collect();
        let command = PlanCommand {
            raw_input: raw_input.into(),
            attachments,
            attachment_error: None,
        };
        let draft = self.take_native_draft(line.into(), cx);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        self.submit_plan_command(command, Some(draft), None, cx);
    }

    pub(super) fn submit_plan_command(
        &mut self,
        command: PlanCommand,
        draft: Option<NativeDraft>,
        reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) {
        let scope = self.selected_scope();
        let finish = move |this: &mut Self,
                           result: io::Result<PlanCommandReceipt>,
                           cx: &mut Context<Self>| {
            let displayed = scope.as_ref().is_none_or(|scope| this.is_turn_scope(scope));
            if !matches!(&result, Ok(receipt) if receipt.result["kind"] == "success")
                && let Some(draft) = draft
                && let Some(scope) = &scope
            {
                this.restore_native_drafts_for(scope, vec![draft], cx);
            }
            let outcome = match result {
                Ok(receipt) => {
                    if displayed {
                        this.reflect_plan(receipt.status, receipt.seq);
                    } else if let Some(scope) = &scope {
                        this.receive_turn_update(
                            scope,
                            super::TurnUpdate::PlanMode {
                                seq: receipt.seq,
                                status: receipt.status,
                            },
                            cx,
                        );
                    }
                    ActionResult::PlanCommand(receipt)
                }
                Err(error) => {
                    if displayed {
                        this.status = Some(error.to_string());
                    }
                    ActionResult::Unavailable
                }
            };
            if let Some(reply) = reply {
                let _ = reply.send(outcome);
            }
            cx.notify();
        };
        if !self.plan_available() || self.is_archived() || self.closing {
            finish(self, Err(io::Error::other("当前会话未启用计划模式。")), cx);
            return;
        }
        if let Some(input) = &self.active_input {
            match input.execute_plan_command(command) {
                Ok(result) => cx
                    .spawn(async move |view, cx| {
                        let result = result
                            .await
                            .unwrap_or_else(|error| Err(io::Error::other(error)));
                        let _ = view.update(cx, |this, cx| finish(this, result, cx));
                    })
                    .detach(),
                Err(error) => finish(self, Err(error), cx),
            }
            return;
        }
        if !self.can_navigate() {
            finish(self, Err(io::Error::other("当前会话正忙。")), cx);
            return;
        }
        let (Ok(store), Ok(workspace), Ok(session)) =
            (self.store(), self.workspace.as_ref(), self.session.as_ref())
        else {
            finish(self, Err(io::Error::other("无法访问选定会话。")), cx);
            return;
        };
        let (workspace, session) = (workspace.clone(), session.clone());
        let task = cx
            .background_executor()
            .spawn(async move { store.execute_plan_command(&workspace, &session, command) });
        self.loading = true;
        self.status = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                if let Ok(receipt) = &result {
                    if let Some(text) = receipt.result["text"].as_str() {
                        this.append_message(Message::command("plan", text.into()));
                    }
                    if let Some(journal) = this.current_session_journal() {
                        journal.refresh();
                    }
                    if receipt.queued
                        && !this.closing
                        && let Err(error) = this.start_session_work(
                            String::new(),
                            None,
                            None,
                            Some(InteractiveInput::default()),
                            cx,
                        )
                    {
                        this.status = Some(error.to_string());
                    }
                }
                finish(this, result, cx);
            });
        })
        .detach();
    }

    pub(super) fn reflect_plan(&mut self, plan: PlanStatus, seq: u64) {
        if self.plan_seq.is_none_or(|current| seq >= current) {
            self.plan = plan;
            self.plan_seq = Some(seq);
        }
    }

    pub(super) fn receive_plan_review(
        &mut self,
        request: PlanReviewRequest,
        reply: mpsc::Sender<PlanReviewDecision>,
        cx: &mut Context<Self>,
    ) {
        if self.closing
            || self
                .cancellation
                .as_ref()
                .is_none_or(dshr_agent_core::Cancellation::is_cancelled)
        {
            return;
        }
        self.close_plan_review(None);
        let feedback = cx.new(|cx| {
            InputState::new(cx)
                .with_multiline(true)
                .with_placeholder("补充修改意见（可选）")
        });
        self.publish_plan_review(request.clone());
        self.plan_review = Some(PlanReview {
            request,
            reply,
            feedback,
            markdown: Markdown::default(),
        });
    }

    pub(super) fn close_plan_review(&mut self, call_id: Option<&str>) -> Option<PlanReview> {
        if call_id.is_some_and(|id| {
            self.plan_review
                .as_ref()
                .is_none_or(|review| review.request.call_id != id)
        }) {
            return None;
        }
        let review = self.plan_review.take()?;
        self.publish_plan_review_closed(&review.request.call_id);
        Some(review)
    }

    pub(super) fn decide_plan(&mut self, id: &str, decision: PlanReviewDecision) -> bool {
        self.close_plan_review(Some(id))
            .is_some_and(|review| review.reply.send(decision).is_ok())
    }

    pub(super) fn plan_chip(&self, cx: &mut Context<Self>) -> Option<Button> {
        if (!self.plan.active && !self.plan.pending) || !self.plan_available() {
            return None;
        }
        let enter = self.plan.active && self.plan.pending;
        let label = match (self.plan.active, self.plan.pending) {
            (true, false) => "计划模式 · 退出",
            (true, true) => "正在退出计划 · 取消",
            (false, true) => "即将进入计划 · 取消",
            _ => return None,
        };
        Some(
            Button::new("plan-mode")
                .label(label)
                .small()
                .outline()
                .disabled(self.is_archived() || self.closing)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_plan_command(
                        PlanCommand {
                            raw_input: if enter { "" } else { " off" }.into(),
                            attachments: vec![],
                            attachment_error: None,
                        },
                        None,
                        None,
                        cx,
                    );
                })),
        )
    }

    pub(super) fn plan_review_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let review = self.plan_review.as_ref()?;
        let approve = review.request.call_id.clone();
        let dismiss = approve.clone();
        let keep = approve.clone();
        let feedback = review.feedback.clone();
        let colors = cx.theme().colors.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .bg(colors.card)
                .p_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("审阅计划"),
                )
                .child(
                    div()
                        .id("plan-review-text")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(review.markdown.render_with_files(
                            &review.request.plan,
                            0,
                            14.,
                            super::session_plugins::SessionResourceTarget::new(&cx.entity(), cx),
                            false,
                            cx,
                        )),
                )
                .child(Textarea::new(&review.feedback))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("plan-dismiss")
                                .label("关闭审阅")
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.decide_plan(&dismiss, PlanReviewDecision::Dismiss);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("plan-keep")
                                .label("继续规划")
                                .tooltip("留在计划模式，将修改意见交给模型")
                                .small()
                                .outline()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let text = feedback.read(cx).text().trim().to_owned();
                                    this.decide_plan(
                                        &keep,
                                        PlanReviewDecision::KeepPlanning {
                                            feedback: (!text.is_empty()).then_some(text),
                                        },
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("plan-approve")
                                .label("批准并执行")
                                .tooltip("退出计划模式，从下一步开始执行计划")
                                .small()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.decide_plan(&approve, PlanReviewDecision::Approve);
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }
}
