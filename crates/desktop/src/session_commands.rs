use std::{env, io, path::PathBuf};

use dshr_agent_core::{
    Cancellation, CompactionConfig, InteractiveCompaction, InteractiveSessions, run_interactive_compaction,
};
use gpui::Context;
use serde_json::json;

use crate::{
    compatibility_host,
    compatibility_turns::{ActionReply, ActionResult},
    delegation_preferences,
};

use super::{
    Conversation, Message, composer_attachments::NativeDraft, session_export::selected_command,
};

pub(super) fn command_input<'a>(line: &'a str, name: &str, label: &str) -> Option<&'a str> {
    let input = line.trim_start().strip_prefix('/')?;
    let rest = input
        .strip_prefix(name)
        .or_else(|| input.strip_prefix(label))?;
    (rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n'])).then_some(rest)
}

impl Conversation {
    pub(super) fn send_permission_command(
        &mut self,
        prompt: &str,
        raw_input: &str,
        cx: &mut Context<Self>,
    ) {
        if self.permission_command_pending {
            return;
        }
        if self.has_draft_attachments() {
            self.status = Some("/permission 不接受附件。".into());
            cx.notify();
            return;
        }
        let preset = raw_input.trim();
        if !matches!(preset, "read-only" | "workspace-write") {
            self.status =
                Some("请输入 /permission read-only 或 /permission workspace-write。".into());
            cx.notify();
            return;
        }
        let Some(scope) = self.selected_scope() else {
            return;
        };
        let Some((mut ready, cancellation)) = self.selected_session_host(cx) else {
            return;
        };
        let input = format!(" {preset}");
        let id = scope.1.clone();
        let prompt = prompt.to_owned();
        self.permission_command_pending = true;
        let task = cx.background_executor().spawn(async move {
            let url = ready
                .wait_for(Option::is_some)
                .await
                .map_err(|_| io::Error::other("无法连接原版权限命令。"))?
                .as_ref()
                .expect("ready session Host")
                .url
                .clone();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                    result = selected_command(&url, &id, "permission", &input, vec![]) => result,
                }
            })
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.permission_command_pending = false;
                if this.is_turn_scope(&scope) {
                    this.status = match result {
                        Ok(value) if value["kind"] == "success" => {
                            if this.composer_draft(cx).serialized() == prompt {
                                this.composer.update(cx, |input, cx| input.set_text("", cx));
                            }
                            None
                        }
                        Ok(value) => value["text"].as_str().map(str::to_owned),
                        Err(error) => Some(error.to_string()),
                    };
                }
                cx.notify();
            });
        })
        .detach();
    }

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
            let workspace = request.workspace.clone();
            let session_id = request.session_id.clone();
            let data_dir = request.data_dir.clone();
            let done = run_interactive_compaction(request, config, &signal)?;
            let events = if done["sourceEventSeq"].is_u64() {
                InteractiveSessions::open(&data_dir)
                    .and_then(|store| store.compaction_command_events(&workspace, &session_id, &done))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            Ok::<_, io::Error>((done, events))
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
                    Ok((value, events)) => {
                        if let Some(message) =
                            Message::command_event(&json!({"data":value, "compactionEvents":events}), "compact")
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
        cx.notify();
    }

    pub(super) fn open_file_from_slash(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        self.choose_attachments(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::command_input;

    #[test]
    fn slash_query_matches_aliases_and_keeps_command_arguments() {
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
