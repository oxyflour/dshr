use std::{env, path::PathBuf};

use dshr_agent_core::{
    Cancellation, CompactionConfig, InteractiveCompaction, run_interactive_compaction,
};
use gpui::{Context, Div, EntityInputHandler, Window, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, Button};
use serde_json::json;

use crate::{
    compatibility_host,
    compatibility_turns::{ActionReply, ActionResult},
    delegation_preferences,
};

use super::{Conversation, Message, composer_attachments::NativeDraft};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlashEntry {
    File,
    Goal,
    Plan,
    Compact,
    Export,
    Feedback,
}

impl SlashEntry {
    fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Goal => "goal",
            Self::Plan => "plan",
            Self::Compact => "compact",
            Self::Export => "export",
            Self::Feedback => "feedback",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::File => "文件",
            Self::Goal => "目标",
            Self::Plan => "计划",
            Self::Compact => "压缩",
            Self::Export => "导出",
            Self::Feedback => "反馈",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::File => "添加附件",
            Self::Goal => "设置或查看长期任务目标",
            Self::Plan => "进入或退出计划模式",
            Self::Compact => "压缩以上对话内容",
            Self::Export => "下载此会话的 ZIP 日志",
            Self::Feedback => "评价或描述当前会话的使用体验",
        }
    }

    fn matches(self, query: &str) -> bool {
        self.name().starts_with(query) || self.label().starts_with(query)
    }
}

#[derive(Default)]
pub(super) struct SlashMenu {
    index: usize,
    query: String,
    dismissed: bool,
}

#[derive(Clone, Copy)]
pub(super) enum SlashKey {
    Previous,
    Next,
    Accept,
    Dismiss,
}

pub(super) fn command_input<'a>(line: &'a str, name: &str, label: &str) -> Option<&'a str> {
    let input = line.trim_start().strip_prefix('/')?;
    let rest = input
        .strip_prefix(name)
        .or_else(|| input.strip_prefix(label))?;
    (rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n'])).then_some(rest)
}

impl Conversation {
    pub(super) fn send_compact_command(
        &mut self,
        line: &str,
        raw_input: &str,
        has_attachments: bool,
        cx: &mut Context<Self>,
    ) {
        let draft = self.take_native_draft(line.into(), cx);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        self.submit_compact_command(raw_input.into(), has_attachments, None, Some(draft), cx);
    }

    pub(super) fn submit_compact_command(
        &mut self,
        raw_input: String,
        has_attachments: bool,
        reply: Option<ActionReply>,
        draft: Option<NativeDraft>,
        cx: &mut Context<Self>,
    ) {
        let scope = self.selected_scope();
        let finish = move |this: &mut Self,
                           outcome: ActionResult,
                           error: Option<String>,
                           cx: &mut Context<Self>| {
            if let Some(draft) = draft
                && !matches!(&outcome, ActionResult::CompactCommand(value) if value["result"]["kind"] == "success")
                && let Some(scope) = &scope
            {
                this.restore_native_drafts_for(scope, vec![draft], cx);
            }
            if let Some(error) = error
                && scope.as_ref().is_none_or(|scope| this.is_turn_scope(scope))
            {
                this.status = Some(error);
            }
            if let Some(reply) = reply {
                let _ = reply.send(outcome);
            }
            cx.notify();
        };
        if self.is_archived() {
            finish(
                self,
                ActionResult::WorkspaceArchived,
                Some("当前会话已归档。".into()),
                cx,
            );
            return;
        }
        let (Ok(home), Ok(workspace), Ok(session_id)) =
            (&self.data_home, &self.workspace, &self.session)
        else {
            finish(
                self,
                ActionResult::Unavailable,
                Some("无法访问选定会话。".into()),
                cx,
            );
            return;
        };
        let policy = delegation_preferences::compact_policy(
            home,
            self.command_preset(),
            self.agent_preset_locked,
        )
        .and_then(|policy| {
            CompactionConfig::from_desktop_rows(
                &policy.ok_or_else(|| std::io::Error::other("当前模式未启用 /compact。"))?,
            )
        });
        let config = match policy {
            Ok(value) => value,
            Err(error) => {
                finish(self, ActionResult::Unavailable, Some(error.to_string()), cx);
                return;
            }
        };
        if !self.closing
            && let Some(input) = &self.active_input
        {
            match input.reject_busy_compaction(raw_input, has_attachments) {
                Ok(result) => cx
                    .spawn(async move |view, cx| {
                        let result = result
                            .await
                            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
                        let _ = view.update(cx, |this, cx| match result {
                            Ok(receipt) => {
                                finish(this, ActionResult::compact_command(receipt), None, cx)
                            }
                            Err(error) => {
                                finish(this, ActionResult::Unavailable, Some(error.to_string()), cx)
                            }
                        });
                    })
                    .detach(),
                Err(error) => finish(self, ActionResult::Busy, Some(error.to_string()), cx),
            }
            return;
        }
        if !self.can_navigate() {
            finish(
                self,
                ActionResult::Busy,
                Some("当前会话正忙，无法压缩。".into()),
                cx,
            );
            return;
        }
        let request = InteractiveCompaction {
            data_dir: home.join("sessions"),
            managed_provider_home: home.join("official-desktop"),
            workspace: workspace.clone(),
            session_id: session_id.clone(),
            default_model: self.default_model.clone(),
            desktop_image_runtime: compatibility_host::desktop_installation().ok(),
            scripted_model: env::var_os("DSHR_DESKTOP_SCRIPT").map(PathBuf::from),
            raw_input,
            has_attachments,
        };
        let cancellation = Cancellation::default();
        let signal = cancellation.clone();
        let (complete, completion) = async_channel::bounded::<()>(1);
        let task = cx.background_executor().spawn(async move {
            let _complete = complete;
            run_interactive_compaction(request, config, &signal)
        });
        self.loading = true;
        self.cancellation = Some(cancellation);
        self.turn_completion = Some(completion);
        self.status = Some("正在压缩会话历史…".into());
        cx.notify();
        cx.spawn(async move |view, cx| {
            let done = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                this.cancellation = None;
                this.turn_completion = None;
                this.status = None;
                if let Some(journal) = this.current_session_journal() {
                    journal.refresh();
                }
                match done {
                    Ok(value) => {
                        if let Some(message) =
                            Message::command_event(&json!({"data":value}), "compact")
                        {
                            this.append_message(message);
                        }
                        finish(this, ActionResult::compact_command(value), None, cx);
                    }
                    Err(error) => {
                        finish(this, ActionResult::Unavailable, Some(error.to_string()), cx)
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn command_preset(&self) -> Option<&str> {
        self.agent_preset.as_ref().map(|(id, _)| id.as_str())
    }

    pub(super) fn composer_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().to_string();
        self.composer_text.reconcile(&text);
        if self.slash_menu.query != text {
            self.slash_menu = SlashMenu {
                query: text,
                ..Default::default()
            };
        }
        cx.notify();
    }

    fn slash_entries(&self) -> Vec<SlashEntry> {
        let Some(query) = self
            .slash_menu
            .query
            .strip_prefix('/')
            .filter(|query| !query.contains(char::is_whitespace))
        else {
            return vec![];
        };
        if self.slash_menu.dismissed
            || self.loading
            || self.closing
            || self.is_archived()
            || self.attachments.choosing
        {
            return vec![];
        }
        let goal = self.data_home.as_ref().ok().is_some_and(|home| {
            delegation_preferences::goal_command_available(
                home,
                self.command_preset(),
                self.agent_preset_locked,
            )
            .is_ok_and(|value| value == Some(true))
        });
        let compact = self.can_navigate()
            && self.data_home.as_ref().ok().is_some_and(|home| {
                delegation_preferences::compact_policy(
                    home,
                    self.command_preset(),
                    self.agent_preset_locked,
                )
                .is_ok_and(|value| value.is_some())
            });
        [
            Some(SlashEntry::File),
            goal.then_some(SlashEntry::Goal),
            self.plan_available().then_some(SlashEntry::Plan),
            compact.then_some(SlashEntry::Compact),
            self.can_export_session().then_some(SlashEntry::Export),
            (self.can_open_feedback() || self.can_run_feedback_command())
                .then_some(SlashEntry::Feedback),
        ]
        .into_iter()
        .flatten()
        .filter(|item| item.matches(query))
        .collect()
    }

    pub(super) fn render_slash_menu(&self, focused: bool, cx: &mut Context<Self>) -> Option<Div> {
        if !focused {
            return None;
        }
        let entries = self.slash_entries();
        if entries.is_empty() {
            return None;
        }
        let colors = cx.theme().colors.clone();
        let all = self.slash_menu.query == "/";
        let mut menu = div()
            .flex()
            .flex_col()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(colors.popover)
            .text_color(colors.popover_foreground)
            .p_1()
            .w_full();
        for (index, entry) in entries.iter().copied().enumerate() {
            if all && (index == 0 || entry == SlashEntry::Compact) {
                menu = menu.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(if entry == SlashEntry::Compact {
                            "指令"
                        } else {
                            "添加"
                        }),
                );
            }
            let button = Button::new(entry.name())
                .label(format!("{}  /{}", entry.label(), entry.name()))
                .tooltip(entry.description())
                .small()
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(this.composer.read(cx).focus_handle_ref());
                    this.pick_slash_entry(entry, cx);
                }));
            menu = menu.child(if index == self.slash_menu.index.min(entries.len() - 1) {
                button.secondary()
            } else {
                button.ghost()
            });
        }
        Some(menu)
    }

    pub(super) fn slash_key(&mut self, key: SlashKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        }) {
            cx.propagate();
            return;
        }
        if self.reference_key(key, false, window, cx) {
            cx.stop_propagation();
            return;
        }
        let entries = self.slash_entries();
        if entries.is_empty() {
            cx.propagate();
            return;
        }
        let index = self.slash_menu.index.min(entries.len() - 1);
        match key {
            SlashKey::Previous => {
                self.slash_menu.index = (index + entries.len() - 1) % entries.len()
            }
            SlashKey::Next => self.slash_menu.index = (index + 1) % entries.len(),
            SlashKey::Dismiss => self.slash_menu.dismissed = true,
            SlashKey::Accept => self.pick_slash_entry(entries[index], cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn pick_slash_on_enter(&mut self, cx: &mut Context<Self>) -> bool {
        let entries = self.slash_entries();
        let Some(query) = self.slash_menu.query.strip_prefix('/') else {
            return false;
        };
        if entries.iter().any(|entry| {
            *entry != SlashEntry::File && (query == entry.name() || query == entry.label())
        }) {
            return false;
        }
        let entry = entries
            .iter()
            .find(|entry| query == entry.name() || query == entry.label())
            .or_else(|| entries.get(self.slash_menu.index.min(entries.len().saturating_sub(1))));
        let Some(entry) = entry else {
            return false;
        };
        self.pick_slash_entry(*entry, cx);
        true
    }

    fn pick_slash_entry(&mut self, entry: SlashEntry, cx: &mut Context<Self>) {
        let (text, submit) = match entry {
            SlashEntry::File => return self.open_file_from_slash(cx),
            SlashEntry::Goal => ("/goal ", false),
            SlashEntry::Plan => ("/计划 ", false),
            SlashEntry::Compact => ("/compact", true),
            SlashEntry::Export => ("/export", true),
            SlashEntry::Feedback => ("/feedback", true),
        };
        self.composer
            .update(cx, |input, cx| input.set_text(text, cx));
        if submit {
            self.send(false, cx);
        }
    }

    pub(super) fn open_file_from_slash(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        self.choose_attachments(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{SlashEntry, command_input};

    #[test]
    fn slash_query_matches_aliases_and_keeps_command_arguments() {
        assert!(SlashEntry::Goal.matches("目"));
        assert!(SlashEntry::Compact.matches("comp"));
        assert!(!SlashEntry::Compact.matches("目标"));
        assert_eq!(
            command_input(" /目标\t 继续", "goal", "目标"),
            Some("\t 继续")
        );
        assert_eq!(command_input("/compact\n", "compact", "压缩"), Some("\n"));
        assert_eq!(command_input("/压缩", "compact", "压缩"), Some(""));
        assert_eq!(command_input("/compactx", "compact", "压缩"), None);
        assert_eq!(command_input("文字 /compact", "compact", "压缩"), None);
    }
}
