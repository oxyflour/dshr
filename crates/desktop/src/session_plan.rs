use std::{io, sync::mpsc};

use dshr_agent_core::{
    InteractiveInput, PlanCommand, PlanCommandReceipt, PlanReviewDecision, PlanReviewRequest,
    PlanStatus, SubmittedContent, SubmittedPrompt,
};
use gpui::Context;

use crate::compatibility_turns::{ActionReply, ActionResult};

use super::{Conversation, Message, composer_attachments::NativeDraft};

pub(super) struct PlanReview {
    pub(super) request: PlanReviewRequest,
    reply: mpsc::Sender<PlanReviewDecision>,
}

impl Conversation {
    pub(super) fn plan_available(&self) -> bool {
        let menu = &self.preset_menu;
        match self.command_preset().or(menu.default_preset.as_deref().filter(|_| !self.agent_preset_locked)) {
            Some(id) => menu.plans.contains(id),
            None => menu.base_plan,
        }
    }

    pub(super) fn send_plan_command(
        &mut self,
        line: &str,
        raw_input: &str,
        submitted: Option<SubmittedPrompt>,
        catalog: &crate::input_catalog::Commands,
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
        self.submit_plan_command(command, Some(draft), None, Some(catalog), cx);
    }

    pub(super) fn submit_plan_command(
        &mut self,
        command: PlanCommand,
        draft: Option<NativeDraft>,
        reply: Option<ActionReply>,
        catalog: Option<&crate::input_catalog::Commands>,
        cx: &mut Context<Self>,
    ) {
        let Some(catalog) = catalog else {
            self.with_commands(cx, move |this, result, cx| match result {
                Ok(catalog) => this.submit_plan_command(command, draft, reply, Some(&catalog), cx),
                Err(_) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(ActionResult::Unavailable);
                    }
                }
            });
            return;
        };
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
        if !catalog.has("plan") || self.is_archived() || self.closing {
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
                    this.append_message(Message::command("plan", receipt.result.clone()));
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
        self.publish_plan_review(request.clone());
        self.plan_review = Some(PlanReview { request, reply });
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
}
