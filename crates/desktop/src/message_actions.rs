use std::time::{Duration, Instant};

use gpui::{App, ClipboardItem, Context, Div, Entity, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName};

use super::{
    Conversation, Message, MessageRole, TurnScope, session_feedback, session_transcript::Row,
};

pub(super) struct CopiedMessage {
    scope: TurnScope,
    row: usize,
    at: Instant,
}

impl Message {
    pub(super) fn copy_text(&self) -> Option<&str> {
        match self.role {
            MessageRole::User if !self.text.is_empty() => Some(&self.text),
            MessageRole::Assistant => Some(
                self.reply_actions
                    .as_ref()?
                    .copy_text
                    .as_deref()
                    .unwrap_or(&self.text),
            ),
            _ => None,
        }
    }
}

impl Conversation {
    fn copy_message(&mut self, scope: &TurnScope, row: usize, cx: &mut Context<Self>) {
        if !self.is_turn_scope(scope) {
            return;
        }
        let Some(Row::Message(message)) = self.messages.get(row) else {
            return;
        };
        let Some(text) = message.copy_text() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        let at = Instant::now();
        self.copied_message = Some(CopiedMessage {
            scope: scope.clone(),
            row,
            at,
        });
        let timer = cx.background_executor().timer(Duration::from_millis(1500));
        cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |this, cx| {
                if this
                    .copied_message
                    .as_ref()
                    .is_some_and(|state| state.at == at)
                {
                    this.copied_message = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

// DSH-ADAPT[message-actions] 原生备用复制、分支和反馈按钮统一为 28 像素圆形，图标 16 像素，行内间距 8 像素。
pub(super) fn action_button(
    id: (&'static str, usize),
    icon: IconName,
    active: bool,
    cx: &App,
) -> Button {
    let colors = &cx.theme().colors;
    Button::new(id)
        .ghost()
        .small()
        .w(px(28.))
        .h(px(28.))
        .p_0()
        .rounded_full()
        .child(Icon::new(icon).size(px(16.)).color(if active {
            colors.primary
        } else {
            colors.muted_foreground
        }))
}

pub(super) fn row(
    view: &Entity<Conversation>,
    index: usize,
    message: &Message,
    cx: &App,
) -> Option<Div> {
    if message.copy_text().is_none() && message.feedback_id.is_none() {
        return None;
    }
    let current = view.read(cx);
    let scope = current.selected_scope()?;
    let copied = current
        .copied_message
        .as_ref()
        .is_some_and(|state| state.scope == scope && state.row == index);
    let copy = message.copy_text().map(|_| {
        let view = view.downgrade();
        let scope = scope.clone();
        action_button(
            ("copy-message", index),
            if copied {
                IconName::Check
            } else {
                IconName::Copy
            },
            copied,
            cx,
        )
        .tooltip(if copied { "已复制" } else { "复制" })
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| this.copy_message(&scope, index, cx));
        })
    });
    let feedback = message
        .feedback_id
        .as_deref()
        .and_then(|id| session_feedback::actions(view, index, id, cx));
    let branch = message.reply_actions.as_ref()
        .filter(|_| !current.is_archived())
        .map(|actions| {
            let fork_at = actions.fork_at;
            let view = view.downgrade();
            action_button(("branch-at-message", index), IconName::ExternalLink, false, cx)
                .disabled(fork_at.is_none() || current.forking_session || current.loading || current.closing)
                .tooltip(if fork_at.is_some() { "从此处创建分支" } else { "该回复之后仍有回合活动" })
                .on_click(move |_, _, cx| {
                    if let Some(seq) = fork_at {
                        let _ = view.update(cx, |this, cx| {
                            if this.is_turn_scope(&scope)
                                && matches!(this.messages.get(index), Some(Row::Message(message))
                                    if message.reply_actions.as_ref().and_then(|actions| actions.fork_at) == Some(seq))
                            {
                                this.fork_after_reply(seq, cx);
                            }
                        });
                    }
                })
        });
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(copy)
            .children(feedback)
            .children(branch),
    )
}
