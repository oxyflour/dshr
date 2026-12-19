use std::{collections::HashSet, path::PathBuf};

use gpui::{App, Context, Div, ListOffset, div, prelude::*, px};
use rok_ui::prelude::ActiveTheme;

use super::{
    ApprovalPrompt, Conversation, InitialSubmission, PlanStatus, SessionHistory, SessionModel,
    SessionPermission, TurnOutcome, TurnScope, TurnUpdate, TurnWorker, Value, composer_queue,
    composer_todos, session_plan, session_questions, session_transcript,
};

pub(super) struct BackgroundTurn {
    pub(super) worker: TurnWorker,
    view: BackgroundView,
    updates: Vec<TurnUpdate>,
    pending: PendingInteractions,
}

#[derive(Clone, Copy)]
pub(super) enum TurnStatus {
    Running,
    AwaitingApproval,
    AwaitingPlanReview,
    AwaitingAnswer,
    Stopping,
    Completed,
    Stopped,
    OutputLimit,
    Failed,
}

impl TurnStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::AwaitingApproval => "等待审批",
            Self::AwaitingPlanReview => "等待审阅计划",
            Self::AwaitingAnswer => "等待答复",
            Self::Stopping => "正在停止",
            Self::Completed => "已完成",
            Self::Stopped => "已停止",
            Self::OutputLimit => "达到输出上限",
            Self::Failed => "运行失败",
        }
    }
}

pub(super) fn sidebar_status_dot(status: Option<TurnStatus>, cx: &App) -> Div {
    let colors = &cx.theme().colors;
    let color = status.map(|status| match status {
        TurnStatus::AwaitingApproval
        | TurnStatus::AwaitingPlanReview
        | TurnStatus::AwaitingAnswer
        | TurnStatus::Running => colors.primary,
        TurnStatus::Failed => colors.destructive_text,
        _ => colors.muted_foreground,
    });
    div()
        .size(px(6.))
        .flex_shrink_0()
        .rounded_full()
        .when_some(color, |dot, color| dot.bg(color))
}

#[derive(Default)]
struct PendingInteractions {
    approval: bool,
    review: Option<String>,
    questions: HashSet<String>,
}

enum BackgroundView {
    LoadingHistory,
    History(Box<SessionHistory>),
    Suspended(Box<SuspendedTurn>),
}

struct SuspendedTurn {
    messages: session_transcript::TranscriptRows,
    working_directory: Option<PathBuf>,
    scroll: ListOffset,
    follow_tail: bool,
    permission: Option<SessionPermission>,
    inherits_default_permission: bool,
    model: Option<SessionModel>,
    agent_preset: Option<(String, String)>,
    agent_preset_locked: bool,
    goal: Option<Value>,
    plan: PlanStatus,
    plan_seq: Option<u64>,
    plan_review: Option<session_plan::PlanReview>,
    questions: Vec<session_questions::QuestionPanel>,
    todos: composer_todos::ComposerTodos,
    queue: composer_queue::ComposerQueue,
    initial_draft: Option<InitialSubmission>,
    approval: Option<ApprovalPrompt>,
    turn_started: bool,
    status: Option<String>,
}

impl BackgroundTurn {
    pub(super) fn waiting_for_history(worker: TurnWorker) -> Self {
        Self {
            worker,
            view: BackgroundView::LoadingHistory,
            updates: Vec::new(),
            pending: PendingInteractions::default(),
        }
    }

    pub(super) fn ready(&self) -> bool {
        !matches!(self.view, BackgroundView::LoadingHistory)
    }

    fn push(&mut self, update: TurnUpdate) {
        match &update {
            TurnUpdate::Approval(_) => self.pending.approval = true,
            TurnUpdate::PlanReview(request, _) => {
                self.pending.review = Some(request.call_id.clone());
            }
            TurnUpdate::PlanReviewClosed(id) if self.pending.review.as_ref() == Some(id) => {
                self.pending.review = None;
            }
            TurnUpdate::Question { request, .. } => {
                self.pending.questions.insert(request.call_id.clone());
            }
            TurnUpdate::QuestionClosed(id, _) => {
                self.pending.questions.remove(id);
            }
            _ => {}
        }
        self.updates.push(update);
    }

    pub(super) fn sidebar_status(&self) -> TurnStatus {
        live_status(
            self.worker.cancellation.is_cancelled(),
            self.pending.approval,
            self.pending.review.is_some(),
            !self.pending.questions.is_empty(),
        )
    }
}

fn live_status(stopping: bool, approval: bool, review: bool, question: bool) -> TurnStatus {
    if stopping {
        TurnStatus::Stopping
    } else if approval {
        TurnStatus::AwaitingApproval
    } else if review {
        TurnStatus::AwaitingPlanReview
    } else if question {
        TurnStatus::AwaitingAnswer
    } else {
        TurnStatus::Running
    }
}

impl Conversation {
    pub(super) fn selected_scope(&self) -> Option<TurnScope> {
        Some((
            self.workspace.as_ref().ok()?.clone(),
            self.session.as_ref().ok()?.clone(),
        ))
    }

    pub(super) fn suspend_selected_turn(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.selected_scope() else {
            return;
        };
        let (Some(cancellation), Some(input), Some(journal), Some(completion)) = (
            self.cancellation.as_ref(),
            self.active_input.as_ref(),
            self.turn_journal.as_ref(),
            self.turn_completion.as_ref(),
        ) else {
            return;
        };
        let worker = TurnWorker {
            cancellation: cancellation.clone(),
            input: input.clone(),
            journal: journal.clone(),
            completion: completion.clone(),
        };
        self.cancellation = None;
        self.active_input = None;
        self.turn_journal = None;
        self.turn_completion = None;
        // Selecting another session supersedes an earlier request to open a fork.
        self.pending_fork = None;
        self.save_pending_question_drafts(cx);
        let view = SuspendedTurn {
            messages: std::mem::take(&mut self.messages),
            working_directory: self.working_directory.take(),
            scroll: self.transcript.logical_scroll_top(),
            follow_tail: self.follow_tail,
            permission: self.permission.take(),
            inherits_default_permission: self.inherits_default_permission,
            model: self.model.take(),
            agent_preset: self.agent_preset.take(),
            agent_preset_locked: self.agent_preset_locked,
            goal: self.goal.take(),
            plan: std::mem::take(&mut self.plan),
            plan_seq: self.plan_seq.take(),
            plan_review: self.plan_review.take(),
            questions: std::mem::take(&mut self.questions),
            todos: std::mem::take(&mut self.todos),
            queue: std::mem::take(&mut self.queue),
            initial_draft: self.initial_draft.take(),
            approval: self.approval.take(),
            turn_started: std::mem::take(&mut self.turn_started),
            status: self.status.take(),
        };
        let pending = PendingInteractions {
            approval: view.approval.is_some(),
            review: view
                .plan_review
                .as_ref()
                .map(|review| review.request.call_id.clone()),
            questions: view
                .questions
                .iter()
                .filter(|panel| panel.reply.is_some())
                .map(|panel| panel.request.call_id.clone())
                .collect(),
        };
        self.background_turns.insert(
            scope,
            BackgroundTurn {
                worker,
                view: BackgroundView::Suspended(Box::new(view)),
                updates: Vec::new(),
                pending,
            },
        );
    }

    pub(super) fn selected_turn_status(&self) -> Option<TurnStatus> {
        self.cancellation.as_ref().map(|signal| {
            live_status(
                signal.is_cancelled(),
                self.approval.is_some(),
                self.plan_review.is_some(),
                self.questions.iter().any(|panel| panel.reply.is_some()),
            )
        })
    }

    pub(super) fn navigation_turn_status(&self, scope: &TurnScope) -> Option<TurnStatus> {
        self.background_turns
            .get(scope)
            .map(BackgroundTurn::sidebar_status)
            .or_else(|| {
                self.is_turn_scope(scope)
                    .then(|| self.selected_turn_status())
                    .flatten()
            })
            .or_else(|| {
                self.background_results
                    .get(scope)
                    .map(|(status, _)| *status)
            })
    }

    pub(super) fn resume_background_turn(
        &mut self,
        scope: TurnScope,
        background: BackgroundTurn,
        cx: &mut Context<Self>,
    ) {
        let BackgroundTurn {
            worker,
            view,
            updates,
            ..
        } = background;
        let (workspace, session) = scope;
        match view {
            BackgroundView::History(history) => {
                self.status = None;
                self.restore(workspace, session, *history, cx);
                self.activate_worker(worker, true);
            }
            BackgroundView::Suspended(view) => {
                let view = *view;
                self.session_switch_generation = self.session_switch_generation.wrapping_add(1);
                self.save_pending_question_drafts(cx);
                self.save_composer_text(cx);
                self.status = view.status;
                self.activate_workspace(workspace);
                self.session = Ok(session);
                self.working_directory = view.working_directory;
                self.messages = view.messages;
                self.transcript.reset(self.messages.display_len());
                self.follow_tail = view.follow_tail;
                if self.follow_tail {
                    self.scroll_to_latest();
                } else {
                    self.transcript.scroll_to(ListOffset {
                        item_ix: view.scroll.item_ix.min(self.messages.display_len()),
                        offset_in_item: view.scroll.offset_in_item.max(px(0.)),
                    });
                }
                self.permission = view.permission;
                self.inherits_default_permission = view.inherits_default_permission;
                if self.inherits_default_permission {
                    self.load_default_permission();
                }
                self.model = view.model;
                self.agent_preset = view.agent_preset;
                self.agent_preset_locked = view.agent_preset_locked;
                self.goal = view.goal;
                self.plan = view.plan;
                self.plan_seq = view.plan_seq;
                self.plan_review = view.plan_review;
                self.questions = view.questions;
                self.todos = view.todos;
                self.queue = view.queue;
                self.initial_draft = view.initial_draft;
                self.approval = view
                    .approval
                    .filter(|_| !worker.cancellation.is_cancelled());
                self.activate_worker(worker, false);
                self.turn_started = view.turn_started;
                self.restore_composer_text(cx);
                self.load_sidebar_titles(cx);
            }
            BackgroundView::LoadingHistory => unreachable!("only open a ready turn"),
        }
        self.reflect_goal_activation();
        for update in updates {
            self.apply(update, cx);
        }
    }

    pub(super) fn receive_turn_update(
        &mut self,
        scope: &TurnScope,
        update: TurnUpdate,
        cx: &mut Context<Self>,
    ) {
        if !self.closing
            && let TurnUpdate::Activity(event) = &update
            && (self.background_turns.contains_key(scope) || self.is_turn_scope(scope))
        {
            self.react_workspace.observe_live_turn(event);
        }
        if let Some(background) = self.background_turns.get_mut(scope) {
            match update {
                TurnUpdate::Baseline(history) => {
                    let title = history.title.clone();
                    background.view = BackgroundView::History(history);
                    self.record_title(&scope.1, title);
                }
                TurnUpdate::Title(title) => self.record_title(&scope.1, Some(title)),
                TurnUpdate::Finished(result, history, unsubmitted) => {
                    let background = self
                        .background_turns
                        .remove(scope)
                        .expect("current background turn");
                    if let BackgroundView::Suspended(mut view) = background.view {
                        for update in background.updates {
                            match update {
                                TurnUpdate::Inbox(splice) => view.queue.apply(&splice),
                                TurnUpdate::QuestionClosed(id, true) => {
                                    self.save_background_question_draft(
                                        scope,
                                        &view.questions,
                                        &id,
                                        cx,
                                    );
                                }
                                _ => {}
                            }
                        }
                        if let Some(history) = history {
                            let history = *history;
                            view.queue
                                .restore(history.queued_turns, history.queued_steps);
                            self.record_title(&scope.1, history.title);
                        }
                        let mut drafts: Vec<_> = view
                            .initial_draft
                            .take()
                            .into_iter()
                            .filter(|_| unsubmitted)
                            .map(|submission| submission.draft)
                            .collect();
                        drafts.extend(view.queue.take_unsubmitted());
                        self.restore_native_drafts_for(scope, drafts, cx);
                    }
                    let status = match &result {
                        Ok(TurnOutcome::Completed) => TurnStatus::Completed,
                        Ok(TurnOutcome::Aborted) => TurnStatus::Stopped,
                        Ok(TurnOutcome::MaxTokens) => TurnStatus::OutputLimit,
                        Ok(TurnOutcome::Blocked) | Err(_) => TurnStatus::Failed,
                    };
                    if let Err(error) = &result {
                        eprintln!("dshr: background turn in {}: {error}", scope.1);
                    }
                    self.background_results
                        .insert(scope.clone(), (status, Self::turn_status(result)));
                    self.refresh_sessions(false, cx);
                }
                update => background.push(update),
            }
            cx.notify();
        } else if self.is_turn_scope(scope) {
            self.apply(update, cx);
        }
    }

    pub(super) fn cancel_background_turns(&self) -> Vec<async_channel::Receiver<()>> {
        self.background_turns
            .values()
            .map(|entry| {
                entry.worker.input.goal_activation().clear();
                entry.worker.cancellation.cancel();
                entry.worker.completion.clone()
            })
            .collect()
    }
}
