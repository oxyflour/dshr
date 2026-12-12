use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use dshr_agent_core::{SubmittedContent, SubmittedPrompt};
use gpui::{ClipboardItem, Context};
use reqwest::{Client, Response, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use super::{Conversation, Message, PluginsPage, TurnScope, WorkspaceAction, composer_attachments::NativeDraft};

pub(crate) enum ExportRequest {
    Copy,
    Save(PathBuf),
    Command {
        input: String,
        attachments: Vec<SubmittedContent>,
    },
}

pub(crate) enum ExportResult {
    Markdown(String),
    Saved,
    Command(Value),
}

#[derive(Serialize)]
pub(super) struct SessionHeaderMenu {
    session: String,
    archived: bool,
    pinned: bool,
    rename: bool,
    fork: Option<bool>,
    pin: Option<bool>,
    archive: Option<bool>,
    plugins: bool,
    export: Option<bool>,
    feedback: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum SessionHeaderAction {
    Rename,
    Fork,
    Pin,
    Unpin,
    Archive,
    Unarchive,
    Plugins,
    CopyMarkdown,
    DownloadLog,
    Feedback,
}

impl Conversation {
    pub(super) fn can_export_session(&self) -> bool {
        self.preset_menu.session_export != Some(false)
            && self.can_open_session_plugins()
            && self.selected_scope().is_some_and(|(workspace, id)| {
                self.turn_started
                    || self
                        .sessions
                        .iter()
                        .any(|entry| entry.id == id && entry.workspace == workspace)
            })
    }

    pub(super) fn session_header_menu_snapshot(&self) -> Option<SessionHeaderMenu> {
        let scope = self.selected_scope()?;
        if self.is_blank_conversation() {
            return None;
        }
        let saved = self.turn_started || self.sessions.iter().any(|entry| entry.id == scope.1 && entry.workspace == scope.0);
        let flags = self.workspace_state.flags(&scope.1);
        let editable = saved && !flags.archived;
        let ready = !self.loading && !self.closing;
        Some(SessionHeaderMenu {
            session: scope.1,
            archived: flags.archived,
            pinned: flags.pinned,
            rename: saved && self.can_rename_title(),
            fork: editable.then_some(ready && !self.forking_session && self.agent_preset_locked),
            pin: editable.then_some(ready),
            archive: saved.then_some(ready),
            plugins: self.can_open_session_plugins(),
            export: self.can_export_session().then_some(!self.session_exporting),
            feedback: self.can_open_feedback(),
        })
    }

    pub(super) fn run_session_header_action(
        &mut self,
        session: &str,
        action: SessionHeaderAction,
        cx: &mut Context<Self>,
    ) {
        use SessionHeaderAction::*;
        let Some(menu) = self.session_header_menu_snapshot().filter(|menu| menu.session == session) else {
            return;
        };
        let Some(scope) = self.selected_scope() else { return };
        match action {
            Rename if menu.rename => self.begin_title_edit(cx),
            Fork if menu.fork == Some(true) => self.fork_current_session(cx),
            Pin if menu.pin == Some(true) && !menu.pinned => {
                self.workspace_action(WorkspaceAction::Pin, false, cx);
            }
            Unpin if menu.pin == Some(true) && menu.pinned => {
                self.workspace_action(WorkspaceAction::Unpin, false, cx);
            }
            Archive if menu.archive == Some(true) && !menu.archived => self.request_archive(false, cx),
            Unarchive if menu.archive == Some(true) && menu.archived => {
                self.workspace_action(WorkspaceAction::Unarchive, false, cx);
            }
            Plugins if menu.plugins => self.open_plugins(PluginsPage::Session, cx),
            CopyMarkdown if menu.export == Some(true) => self.start_session_export(scope, ExportRequest::Copy, None, cx),
            DownloadLog if menu.export == Some(true) => self.choose_session_export_path(scope, cx),
            Feedback if menu.feedback => {
                if !self.open_hosted_feedback(None, cx) {
                    self.status = Some("无法打开原版反馈表单。".into());
                }
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn send_export_command(
        &mut self,
        line: &str,
        input: &str,
        submitted: Option<SubmittedPrompt>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_export_session() || self.session_exporting {
            self.status = Some(
                if self.session_exporting {
                    "已有会话导出正在进行。"
                } else {
                    "当前会话无法使用 /export。"
                }
                .into(),
            );
            cx.notify();
            return;
        }
        let scope = self.selected_scope().expect("exportable session");
        let attachments = submitted
            .into_iter()
            .flat_map(|prompt| prompt.content)
            .filter(|part| !matches!(part, SubmittedContent::Text { .. }))
            .collect();
        let draft = self.take_native_draft(line.into(), cx);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        self.start_session_export(
            scope,
            ExportRequest::Command {
                input: input.into(),
                attachments,
            },
            Some(draft),
            cx,
        );
    }

    fn choose_session_export_path(&mut self, scope: TurnScope, cx: &mut Context<Self>) {
        if self.session_exporting || !self.is_turn_scope(&scope) || !self.can_export_session() {
            return;
        }
        let directory = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|home| home.join("Downloads"))
            .filter(|downloads| downloads.is_dir());
        let chosen = cx.prompt_for_new_path(
            directory.as_deref().unwrap_or(&scope.0),
            Some(&zip_filename(&scope.1)),
        );
        self.session_exporting = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let choice = chosen.await;
            let _ = view.update(cx, |this, cx| {
                this.session_exporting = false;
                if this.is_turn_scope(&scope) {
                    match choice {
                        Ok(Ok(Some(path))) => {
                            this.start_session_export(scope, ExportRequest::Save(path), None, cx)
                        }
                        Ok(Err(error)) => this.status = Some(error.to_string()),
                        Ok(Ok(None)) | Err(_) => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_session_export(
        &mut self,
        scope: TurnScope,
        request: ExportRequest,
        draft: Option<NativeDraft>,
        cx: &mut Context<Self>,
    ) {
        if self.session_exporting || !self.is_turn_scope(&scope) {
            return;
        }
        let Some((mut ready, cancellation)) = self.selected_session_host(cx) else {
            if let Some(draft) = draft {
                self.restore_native_drafts_for(&scope, vec![draft], cx);
            }
            cx.notify();
            return;
        };
        self.session_exporting = true;
        self.status = Some("正在导出会话…".into());
        cx.notify();
        let id = scope.1.clone();
        let worker = cx.background_executor().spawn(async move {
            let url = ready
                .wait_for(Option::is_some)
                .await
                .map_err(|_| io::Error::other("无法启动会话导出插件。"))?
                .as_ref()
                .expect("ready export Host")
                .url
                .clone();
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(async {
                    tokio::select! {
                        biased;
                        () = cancellation.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                        result = export(&url, &id, request) => result,
                    }
                })
        });
        cx.spawn(async move |view, cx| {
            let result = worker.await;
            let _ = view.update(cx, |this, cx| {
                this.session_exporting = false;
                let success = matches!(&result, Ok(ExportResult::Command(value)) if value["kind"] == "success");
                if !success && let Some(draft) = draft {
                    this.restore_native_drafts_for(&scope, vec![draft], cx);
                }
                if this.is_turn_scope(&scope) {
                    this.status = None;
                    match result {
                        Ok(ExportResult::Markdown(text)) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            this.status = Some("已复制会话 Markdown。".into());
                        }
                        Ok(ExportResult::Saved) => this.status = Some("已保存会话日志。".into()),
                        Ok(ExportResult::Command(value)) => {
                            this.append_message(Message::command("export", value));
                            if success {
                                this.choose_session_export_path(scope, cx);
                            }
                        }
                        Err(error) => this.status = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        }).detach();
    }
}

fn zip_filename(id: &str) -> String {
    let safe: String = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("dsh-session-{safe}.zip")
}

/// Use the native Host's selected-session authorization and the same routes as the original client.
pub(crate) async fn export(
    url: &Url,
    id: &str,
    request: ExportRequest,
) -> io::Result<ExportResult> {
    if let ExportRequest::Command { input, attachments } = request {
        return selected_command(url, id, "export", &input, attachments)
            .await
            .map(ExportResult::Command);
    }
    let (client, cookie) = authenticated_host(url).await?;
    let route = match &request {
        ExportRequest::Copy => "/api/session.markdown",
        ExportRequest::Save(_) => "/api/session.export",
        ExportRequest::Command { .. } => unreachable!(),
    };
    let mut address = url.join(route).map_err(io::Error::other)?;
    address.query_pairs_mut().append_pair("sessionId", id);
    if matches!(&request, ExportRequest::Save(_)) {
        address
            .query_pairs_mut()
            .append_pair("includeDescendants", "true");
    }
    let response = client
        .get(address)
        .header(header::ORIGIN, url.origin().ascii_serialization())
        .header(header::COOKIE, cookie)
        .send()
        .await
        .map_err(http_error)?;
    if !response.status().is_success() {
        return Err(io::Error::other(format!(
            "会话导出失败（HTTP {}）。",
            response.status().as_u16(),
        )));
    }
    match request {
        ExportRequest::Copy => {
            let bytes = response.bytes().await.map_err(http_error)?;
            Ok(ExportResult::Markdown(
                String::from_utf8(bytes.to_vec()).map_err(io::Error::other)?,
            ))
        }
        ExportRequest::Save(path) => {
            save_archive(response, &path).await?;
            Ok(ExportResult::Saved)
        }
        ExportRequest::Command { .. } => unreachable!(),
    }
}

pub(super) async fn authenticated_host(url: &Url) -> io::Result<(Client, header::HeaderValue)> {
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(http_error)?;
    let auth = client.get(url.clone()).send().await.map_err(http_error)?;
    let cookies = auth
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok()?.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    if !auth.status().is_redirection() || cookies.is_empty() {
        return Err(io::Error::other("官方会话鉴权失败。"));
    }
    let mut cookie = header::HeaderValue::from_str(&cookies).map_err(io::Error::other)?;
    cookie.set_sensitive(true);
    Ok((client, cookie))
}

pub(crate) async fn selected_command(
    url: &Url,
    id: &str,
    name: &str,
    input: &str,
    attachments: Vec<SubmittedContent>,
) -> io::Result<Value> {
    let (client, cookie) = authenticated_host(url).await?;
    let address = url
        .join("/api/commands/execute")
        .map_err(io::Error::other)?;
    let args =
        json!({"agentId":id,"line":format!("/{name}{input}"),"submittedAttachments":attachments});
    let response = client.post(address)
        .header(header::ORIGIN, url.origin().ascii_serialization())
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json").body(json!({
            "type":"client-request","method":"commands/execute","rpcId":"native-session-command","payload":{"args":args},
        }).to_string())
        .send().await.map_err(http_error)?;
    if !response.status().is_success() {
        return Err(io::Error::other(format!(
            "会话命令 /{name} 失败（HTTP {}）。",
            response.status().as_u16()
        )));
    }
    let bytes = response.bytes().await.map_err(http_error)?;
    let reply: Value = serde_json::from_slice(&bytes)?;
    let result = &reply["result"];
    let outcome = &result["value"]["result"];
    if result["ok"] == true
        && matches!(outcome["kind"].as_str(), Some("success" | "error"))
        && outcome["text"].is_string()
    {
        Ok(outcome.clone())
    } else if result["error"]["code"] == "session/agent-busy" {
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("当前回合仍在运行，请在结束后执行 /{name}。"),
        ))
    } else if result["error"]["code"] == "gateway/invocation-unavailable" {
        Err(io::Error::other(format!("当前会话未启用 /{name}。")))
    } else {
        Err(io::Error::other(format!("无法记录 /{name} 命令。")))
    }
}

async fn save_archive(mut response: Response, path: &Path) -> io::Result<()> {
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        != Some("application/zip")
    {
        return Err(io::Error::other("官方导出器未返回 ZIP 文件。"));
    }
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("保存位置无效。"))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    while let Some(chunk) = response.chunk().await.map_err(http_error)? {
        staged.write_all(&chunk)?;
    }
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn http_error(error: reqwest::Error) -> io::Error {
    io::Error::other(error.without_url())
}
