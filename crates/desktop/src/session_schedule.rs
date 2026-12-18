use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

use dshr_agent_core::{InteractiveSessions, ScheduleAdmission, ScheduledReminder};
use gpui::{Context, Task};
#[cfg(test)]
use reqwest::{Client, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(test)]
use url::Url;

use crate::compatibility_turns::{
    ActionReply, ActionResult, ScheduleCatalog, ScheduleRequest, ScheduleSessionCreation,
};

#[cfg(test)]
use super::session_export::authenticated_host;
use super::{Conversation, SessionWake, TurnScope};

#[cfg(test)]
pub(crate) async fn hosted_schedule_rpc(
    url: &Url,
    deletion: Option<(&str, &str)>,
) -> io::Result<Value> {
    let (client, cookie) = authenticated_host(url).await?;
    if let Some((session, task)) = deletion {
        let current = call_schedule(
            &client,
            url,
            &cookie,
            "view",
            json!({"request":{"id":task}}),
        )
        .await?;
        if current["ok"] != true || !schedule_task_involves(&current["value"], session) {
            return Ok(json!({"ok":false}));
        }
        return call_schedule(
            &client,
            url,
            &cookie,
            "edit",
            json!({"request":{"id":task, "action":"delete"}}),
        )
        .await;
    }
    call_schedule(&client, url, &cookie, "catalog", json!({})).await
}

#[cfg(test)]
async fn call_schedule(
    client: &Client,
    url: &Url,
    cookie: &header::HeaderValue,
    action: &str,
    args: Value,
) -> io::Result<Value> {
    let method = format!("schedule/{action}");
    let address = url
        .join(&format!("/api/{method}"))
        .map_err(io::Error::other)?;
    let mut response: Value = client.post(address)
        .header(header::ORIGIN, url.origin().ascii_serialization())
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"type":"client-request", "method":method, "rpcId":"gpui-schedule", "payload":{"args":args}}).to_string())
        .send().await.map_err(io::Error::other)?
        .error_for_status().map_err(io::Error::other)?
        .json().await.map_err(io::Error::other)?;
    Ok(response["result"].take())
}

pub(crate) fn schedule_task_involves(task: &Value, session: &str) -> bool {
    let target = if task["target"]["kind"] == "new" {
        &task["lastDelivery"]["targetSessionId"]
    } else {
        &task["target"]["sessionId"]
    };
    target == session
        || task["involvedSessionIds"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == session))
}

pub(super) enum CatalogScope {
    Active,
    All,
}

impl CatalogScope {
    fn known_empty(&self, home: &Path) -> bool {
        saved_schedule(home).is_ok_and(|tasks| match self {
            Self::Active => tasks
                .values()
                .all(|task| matches!(task["status"].as_str(), Some("paused" | "ended"))),
            Self::All => tasks.is_empty(),
        })
    }
}

impl Conversation {
    pub(super) fn request_hosted_schedule(
        &mut self,
        scope: CatalogScope,
        deletion: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Value>>> {
        if deletion.is_none()
            && self.scheduler.is_none()
            && let Ok(home) = &self.data_home
            && scope.known_empty(home)
        {
            return Some(Task::ready(Some(json!({"ok":true,"value":[]}))));
        }
        let channel = self.schedule_service(cx)?;
        Some(
            cx.background_executor()
                .spawn(async move { crate::schedule_worker::tasks(&channel, deletion).ok() }),
        )
    }

    pub(super) fn start_schedule_conversation(
        &mut self,
        scope: &str,
        prompt: String,
        cx: &mut Context<Self>,
    ) {
        if !self.is_schedule_window(scope) || !self.can_change_selection() {
            return;
        }
        let Some((_, previous)) = self.selected_scope() else {
            return;
        };
        if self.agent_preset_locked
            || self.turn_started
            || self.cancellation.is_some()
            || self.is_archived()
        {
            self.new_session(cx);
            if self
                .session
                .as_ref()
                .map_or(true, |current| *current == previous)
            {
                return;
            }
        }
        self.composer.update(cx, |input, cx| {
            let draft = input.text();
            let text = if draft.is_empty() {
                prompt
            } else {
                format!("{draft}\n\n{prompt}")
            };
            input.set_text(text, cx);
        });
        self.save_composer_text(cx);
        if let Some(window) = self.main_window {
            let composer = self.composer.clone();
            let _ = window.update(cx, |_, window, cx| {
                window.activate_window();
                window.focus(composer.read(cx).focus_handle_ref());
            });
        }
        cx.notify();
    }

    pub(super) fn open_scheduled_session(
        &mut self,
        scope: &str,
        id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.is_schedule_window(scope) || !self.can_change_selection() {
            return;
        }
        let Ok(store) = self.store() else {
            return;
        };
        let scope = scope.to_owned();
        let target = id.clone();
        let lookup = cx
            .background_executor()
            .spawn(async move { store.scheduled_session_workspace(&target) });
        cx.spawn(async move |view, cx| {
            let workspace = lookup.await;
            let _ = view.update(cx, |this, cx| {
                if !this.is_schedule_window(&scope) || !this.can_change_selection() {
                    return;
                }
                if let Some(window) = this.main_window {
                    let _ = window.update(cx, |_, window, _| window.activate_window());
                }
                match workspace {
                    Ok(workspace) => this.open_session(workspace, id, cx),
                    Err(_) => this.status = Some("找不到自动化任务关联的会话。".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn accept_schedule_request(
        &mut self,
        session_id: String,
        request: ScheduleRequest,
        reply: ActionReply,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            let _ = reply.send(ActionResult::Unavailable);
            return;
        }
        let request = match request {
            ScheduleRequest::Catalog => {
                self.read_schedule_catalog(reply, cx);
                return;
            }
            ScheduleRequest::Target => {
                self.read_schedule_target(session_id, reply, cx);
                return;
            }
            ScheduleRequest::Reservation {
                cwd,
                agent_preset,
                create,
            } => {
                self.provision_schedule_session(session_id, cwd, agent_preset, create, reply, cx);
                return;
            }
            request => request,
        };
        let Ok(store) = self.store() else {
            let _ = reply.send(ActionResult::Unavailable);
            return;
        };
        let locate = store.clone();
        let target = session_id.clone();
        let workspace = cx
            .background_executor()
            .spawn(async move { locate.scheduled_session_workspace(&target) });
        cx.spawn(async move |view, cx| {
            let workspace = match workspace.await {
                Ok(workspace) => workspace,
                Err(error) => {
                    let _ = reply.send(schedule_error(error));
                    return;
                }
            };
            let _ = view.update(cx, |this, cx| {
                this.handle_schedule_request(store, (workspace, session_id), request, reply, cx)
            });
        })
        .detach();
    }

    fn provision_schedule_session(
        &self,
        id: String,
        cwd: Option<PathBuf>,
        agent_preset: Option<String>,
        create: Option<ScheduleSessionCreation>,
        reply: ActionReply,
        cx: &mut Context<Self>,
    ) {
        let (Ok(store), Ok(home)) = (self.store(), self.data_home.as_ref()) else {
            let _ = reply.send(ActionResult::Unavailable);
            return;
        };
        if self.workspace_state.flags(&id).archived {
            let _ = reply.send(ActionResult::WorkspaceArchived);
            return;
        }
        let home = home.clone();
        cx.background_executor()
            .spawn(async move {
                let provision = || -> io::Result<ActionResult> {
                    if !has_schedule_reservation(
                        &home,
                        &id,
                        cwd.as_deref(),
                        agent_preset.as_deref(),
                    )? {
                        return Ok(ActionResult::ScheduleNotReserved);
                    }
                    if let Some(ScheduleSessionCreation { preset }) = create {
                        let workspace = match cwd {
                            Some(cwd) => std::path::absolute(cwd)?,
                            None => std::env::current_dir()?,
                        };
                        store.create_scheduled_session(&workspace, &id, preset.as_deref())?;
                    }
                    Ok(ActionResult::Accepted)
                };
                let _ = reply.send(provision().unwrap_or_else(schedule_error));
            })
            .detach();
    }

    fn handle_schedule_request(
        &self,
        store: InteractiveSessions,
        scope: TurnScope,
        request: ScheduleRequest,
        reply: ActionReply,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            let _ = reply.send(ActionResult::Unavailable);
            return;
        }
        if self.workspace_state.flags(&scope.1).archived || self.archive_pending.contains(&scope) {
            let _ = reply.send(ActionResult::WorkspaceArchived);
            return;
        }
        let running = if self.is_turn_scope(&scope) {
            self.cancellation.is_some()
        } else {
            self.background_turns.contains_key(&scope)
        };
        match request {
            ScheduleRequest::Snapshot => {
                let read = cx
                    .background_executor()
                    .spawn(async move { store.scheduled_reminder_snapshot(&scope.0, &scope.1) });
                cx.spawn(async move |_, _| {
                    let result = match read.await {
                        Ok((pending, titled)) => ActionResult::ScheduleSnapshot {
                            pending,
                            running,
                            titled,
                        },
                        Err(error) => schedule_error(error),
                    };
                    let _ = reply.send(result);
                })
                .detach();
            }
            ScheduleRequest::Deliver { reminder } => {
                self.receive_reminder(store, scope, reminder, reply, cx)
            }
            ScheduleRequest::Reservation { .. } => unreachable!(),
            ScheduleRequest::Catalog => unreachable!(),
            ScheduleRequest::Target => unreachable!(),
        }
    }

    fn receive_reminder(
        &self,
        store: InteractiveSessions,
        scope: TurnScope,
        reminder: ScheduledReminder,
        reply: ActionReply,
        cx: &mut Context<Self>,
    ) {
        let message_id = reminder.message_id.clone();
        let (input, cancellation, completion) = if self.is_turn_scope(&scope) {
            (
                self.active_input.as_ref(),
                self.cancellation.as_ref(),
                self.turn_completion.clone(),
            )
        } else if let Some(background) = self.background_turns.get(&scope) {
            let worker = &background.worker;
            (
                Some(&worker.input),
                Some(&worker.cancellation),
                Some(worker.completion.clone()),
            )
        } else {
            (None, None, None)
        };
        let submit: Task<io::Result<ScheduleAdmission>> = match input {
            Some(input) if cancellation.is_some_and(|turn| !turn.is_cancelled()) => {
                let receipt = input.admit_scheduled_reminder(reminder);
                cx.background_executor()
                    .spawn(async move { receipt?.await.map_err(io::Error::other)? })
            }
            None => {
                let store = store.clone();
                let scope = scope.clone();
                cx.background_executor().spawn(async move {
                    store.admit_scheduled_reminder(&scope.0, &scope.1, &reminder)
                })
            }
            _ => {
                let _ = reply.send(ActionResult::Busy);
                return;
            }
        };
        cx.spawn(async move |view, cx| {
            let result = match submit.await {
                Ok(result) => result,
                Err(error) => {
                    let _ = reply.send(schedule_error(error));
                    return;
                }
            };
            let _ = reply.send(ActionResult::ScheduleCommitted(result));
            if result != ScheduleAdmission::Pending {
                return;
            }
            if let Some(completion) = completion {
                let _ = completion.recv().await;
                let check_scope = scope.clone();
                let check_id = message_id.clone();
                let pending = cx
                    .background_executor()
                    .spawn(async move {
                        store
                            .pending_scheduled_reminders(&check_scope.0, &check_scope.1)
                            .is_ok_and(|messages| {
                                messages.iter().any(|message| message["id"] == check_id)
                            })
                    })
                    .await;
                if !pending {
                    return;
                }
            }
            let _ = view.update(cx, |this, cx| {
                this.wake_session(SessionWake::Schedule { scope, message_id }, cx)
            });
        })
        .detach();
    }

    fn read_schedule_catalog(&self, reply: ActionReply, cx: &mut Context<Self>) {
        let Ok(store) = self.store() else {
            let _ = reply.send(ActionResult::Unavailable);
            return;
        };
        let archive = self.workspace_state.clone();
        let mut running = self
            .background_turns
            .keys()
            .map(|(_, id)| id.clone())
            .collect::<HashSet<_>>();
        if self.cancellation.is_some()
            && let Ok(id) = &self.session
        {
            running.insert(id.clone());
        }
        cx.background_executor()
            .spawn(async move {
                let result = schedule_catalog(&store, &archive, &running)
                    .map(ActionResult::ScheduleCatalog)
                    .unwrap_or_else(schedule_error);
                let _ = reply.send(result);
            })
            .detach();
    }

    fn read_schedule_target(&self, id: String, reply: ActionReply, cx: &Context<Self>) {
        if self.workspace_state.flags(&id).archived {
            let _ = reply.send(ActionResult::WorkspaceArchived);
            return;
        }
        let Ok(store) = self.store() else {
            let _ = reply.send(ActionResult::Unavailable);
            return;
        };
        cx.background_executor()
            .spawn(async move {
                let result = store
                    .scheduled_target_stat(&id)
                    .map(ActionResult::ScheduleTarget)
                    .unwrap_or_else(schedule_error);
                let _ = reply.send(result);
            })
            .detach();
    }
}

fn schedule_catalog(
    store: &InteractiveSessions,
    archive: &crate::workspace_state::WorkspaceState,
    running: &HashSet<String>,
) -> io::Result<ScheduleCatalog> {
    let mut items = Vec::new();
    let mut archived_session_ids = Vec::new();
    for entry in store.list()? {
        let Ok(log) = store.committed_log(&entry.workspace, &entry.id) else {
            continue;
        };
        if log.header()["delegationDepth"]
            .as_u64()
            .is_some_and(|depth| depth > 0)
        {
            continue;
        }
        if archive.flags(&entry.id).archived {
            archived_session_ids.push(entry.id.clone());
        }
        let mut blank = true;
        let mut updated = entry.created_at;
        let mut title = None;
        for event in log.events() {
            match event["type"].as_str() {
                Some("turn/start") => blank = false,
                Some("user/message") if event["data"]["source"]["kind"] == "user" => {
                    updated = updated.max(event["time"].as_u64().unwrap_or_default());
                }
                Some("session/title") => title = event["data"]["title"].as_str(),
                _ => (),
            }
        }
        let mut row = json!({
            "sessionId": entry.id, "cwd": entry.workspace, "updatedAt": updated,
            "agentAvailable": false, "running": running.contains(&entry.id), "blank": blank,
            "formatStatus": "current",
        });
        if let (Some(title), Some(cut)) = (
            title,
            log.events().last().and_then(|event| event["seq"].as_u64()),
        ) {
            row["projections"] = json!({"kind":"cached", "asOfSeq":cut, "values":{"title":title}});
        }
        items.push(row);
    }
    archived_session_ids.sort_unstable();
    Ok(ScheduleCatalog {
        items,
        archived_session_ids,
    })
}

/// This is a startup hint. The original plugin still decides whether a task can run.
pub(crate) fn has_saved_schedule_work(data_home: &Path) -> bool {
    saved_schedule(data_home)
        .is_ok_and(|tasks| tasks.values().any(|task| task["status"] == "active"))
}

fn saved_schedule(data_home: &Path) -> io::Result<serde_json::Map<String, Value>> {
    let file = match std::fs::File::open(data_home.join("official-desktop/storages/schedule.json"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    let mut document: Value = serde_json::from_reader(file)?;
    let tasks = document
        .get_mut("tables")
        .and_then(|tables| tables.get_mut("tasks"));
    match tasks.map(Value::take).unwrap_or(Value::Null) {
        Value::Object(tasks) => Ok(tasks),
        Value::Null => Ok(Default::default()),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid original schedule task table",
        )),
    }
}

fn has_schedule_reservation(
    home: &Path,
    id: &str,
    cwd: Option<&Path>,
    agent_preset: Option<&str>,
) -> io::Result<bool> {
    Ok(saved_schedule(home)?.values().any(|task| {
        let target = &task["target"];
        let reserved = match target["kind"].as_str() {
            Some("new_once") => target["sessionId"].as_str(),
            Some("new") => task["pendingDelivery"]["targetSessionId"].as_str(),
            None if target.is_null() && task["sessionId"].is_null() => None,
            _ => return false,
        };
        let matches_reservation = match reserved {
            Some(reserved) => reserved == id,
            None if target["kind"] != "new" && id.starts_with("session-schedule-") => {
                task["record"]["id"].as_str().is_some_and(|record| {
                    id == format!("session-schedule-{:x}", Sha256::digest(record.as_bytes()))
                })
            }
            None => false,
        };
        let create = &target["create"];
        matches_reservation
            && create["cwd"].as_str().map(Path::new) == cwd
            && create["agentPreset"].as_str() == agent_preset
    }))
}

fn schedule_error(error: io::Error) -> ActionResult {
    match error.kind() {
        io::ErrorKind::NotFound => ActionResult::WorkspaceNotFound,
        io::ErrorKind::WouldBlock | io::ErrorKind::BrokenPipe => ActionResult::Busy,
        _ => ActionResult::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn original_task_store_only_wakes_desktop_for_an_active_task() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        assert!(!has_saved_schedule_work(home.path()));
        let original = home.path().join("official-desktop/storages");
        fs::create_dir_all(&original)?;
        let schedule = original.join("schedule.json");
        fs::write(
            &schedule,
            r#"{"tables":{"tasks":{"one":{"status":"paused"},"two":{"status":"ended"}}}}"#,
        )?;
        assert!(!has_saved_schedule_work(home.path()));
        assert!(CatalogScope::Active.known_empty(home.path()));
        assert!(!CatalogScope::All.known_empty(home.path()));
        fs::write(
            &schedule,
            r#"{"tables":{"tasks":{"one":{"status":"active"},"two":{"status":"ended"}}}}"#,
        )?;
        assert!(has_saved_schedule_work(home.path()));
        assert!(!CatalogScope::Active.known_empty(home.path()));
        fs::write(&schedule, "invalid")?;
        assert!(!CatalogScope::Active.known_empty(home.path()));
        Ok(())
    }

    #[test]
    fn original_task_creation_requires_a_matching_reserved_identity_and_parameters()
    -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let original = home.path().join("official-desktop/storages");
        fs::create_dir_all(&original)?;
        fs::write(
            original.join("schedule.json"),
            r#"{"tables":{"tasks":{
            "once":{"target":{"kind":"new_once","sessionId":"session-once","create":{"cwd":"project","agentPreset":"standard"}}},
            "each":{"target":{"kind":"new","create":{}},"pendingDelivery":{"targetSessionId":"session-each"}},
            "existing":{"target":{"kind":"session","sessionId":"session-existing"}},
            "legacy":{"record":{"id":"legacy-id"},"target":{"kind":"new_once"}}
        }}}"#,
        )?;
        let match_reservation =
            |id, cwd, preset| has_schedule_reservation(home.path(), id, cwd, preset);
        assert!(match_reservation(
            "session-once",
            Some(Path::new("project")),
            Some("standard")
        )?);
        assert!(!match_reservation("session-once", None, Some("standard"))?);
        assert!(!match_reservation(
            "session-once",
            Some(Path::new("project")),
            None
        )?);
        assert!(match_reservation("session-each", None, None)?);
        assert!(!match_reservation("session-existing", None, None)?);
        assert!(!match_reservation("session-unrelated", None, None)?);
        let legacy = format!("session-schedule-{:x}", Sha256::digest(b"legacy-id"));
        assert!(match_reservation(&legacy, None, None)?);
        Ok(())
    }
}
