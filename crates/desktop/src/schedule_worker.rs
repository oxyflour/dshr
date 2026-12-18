use crate::compatibility_host::{McpChannel, McpCommand, desktop_installation};
use dshr_agent_core::Cancellation;
use dshr_plugin_host::DesktopSchedule;
use serde_json::{Value, json};
use std::{collections::VecDeque, io, path::Path, sync::mpsc, time::Duration};

pub(super) enum ScheduleEvent {
    Request {
        session_id: String,
        request: crate::compatibility_turns::ScheduleRequest,
        reply: crate::compatibility_turns::ActionReply,
    },
    Changed,
    Reconnected(async_channel::Sender<McpCommand>),
    #[cfg(test)]
    Idle,
    Closed(io::Result<()>),
}

pub(super) struct Scheduler {
    pub channel: McpChannel,
    pub finished: async_channel::Receiver<()>,
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.channel.shutdown.cancel();
    }
}

impl Scheduler {
    pub fn start(home: &Path) -> io::Result<(Self, async_channel::Receiver<ScheduleEvent>)> {
        let (commands, pending) = async_channel::unbounded();
        let (events, updates) = async_channel::unbounded();
        let (complete, finished) = async_channel::bounded(1);
        let shutdown = Cancellation::default();
        let stop = shutdown.clone();
        let home = home.to_owned();
        std::thread::Builder::new()
            .name("dshr-schedule".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .and_then(|runtime| runtime.block_on(run(&home, pending, &events, &stop)));
                if !stop.is_cancelled() {
                    stop.cancel();
                    let _ = events.try_send(ScheduleEvent::Closed(result));
                }
                drop(complete);
            })?;
        Ok((
            Self {
                channel: McpChannel {
                    commands,
                    shutdown,
                    #[cfg(test)]
                    schedule: true,
                },
                finished,
            },
            updates,
        ))
    }
}

// Drop both the outstanding replies and the receive end held by this
// generation. A delayed send on any old clone must fail even after recovery.
fn replace_commands(
    commands: &mut async_channel::Receiver<McpCommand>,
    queue: &mut VecDeque<McpCommand>,
) -> async_channel::Sender<McpCommand> {
    commands.close();
    queue.clear();
    while commands.try_recv().is_ok() {}
    let (sender, receiver) = async_channel::unbounded();
    *commands = receiver;
    sender
}

async fn run(
    home: &Path,
    mut commands: async_channel::Receiver<McpCommand>,
    events: &async_channel::Sender<ScheduleEvent>,
    stop: &Cancellation,
) -> io::Result<()> {
    let executable = desktop_installation()?;
    let mut queue = VecDeque::new();
    let mut recovered = false;
    loop {
        let worker =
            DesktopSchedule::open(dshr_agent_core::plugin_runtime(), &executable, home).await?;
        let changed = tokio::sync::Notify::new();
        let mut callback = |op: &str, mut args: Value| {
            stop.check()?;
            let send = |event| {
                events
                    .try_send(event)
                    .map_err(|_| io::ErrorKind::BrokenPipe)
            };
            match op {
                "changed" => {
                    changed.notify_one();
                    send(ScheduleEvent::Changed)?;
                    Ok(Value::Null)
                }
                "schedule" => {
                    let (reply, result) = mpsc::channel();
                    send(ScheduleEvent::Request {
                        session_id: serde_json::from_value(args["sessionId"].take())?,
                        request: serde_json::from_value(args["request"].take())?,
                        reply,
                    })?;
                    loop {
                        stop.check()?;
                        match result.recv_timeout(Duration::from_millis(35)) {
                            Ok(receipt) => return Ok(serde_json::to_value(receipt)?),
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(_) => return Err(io::ErrorKind::BrokenPipe.into()),
                        }
                    }
                }
                _ => Err(io::ErrorKind::InvalidInput.into()),
            }
        };
        let result = tokio::select! {
            _ = stop.cancelled() => Ok(false),
            result = worker.listen(&mut callback) => result.map(|_| false),
            idle = process_requests(&worker, &commands, &changed, &mut queue) => Ok(idle),
        };
        if result.is_err() && !recovered && worker.lost_subscription() && !stop.is_cancelled() {
            // The in-flight request was dropped by select. Never replay it.
            // Reject buffered commands from the lost generation and let
            // the release scheduler recover from its own durable records.
            recovered = true;
            let next = replace_commands(&mut commands, &mut queue);
            let _ = worker.close().await;
            if stop.is_cancelled() {
                return Ok(());
            }
            if !crate::conversation::has_saved_schedule_work(home) {
                return result.map(|_| ());
            }
            if events.try_send(ScheduleEvent::Reconnected(next)).is_err() {
                return Ok(());
            }
            continue;
        }
        worker.close().await?;
        if !result? {
            return Ok(());
        }
        recovered = false;
        // Preserve the channel while Node is gone. A request arriving during
        // disposal waits for EOF and never opens a second JSON writer.
        #[cfg(test)]
        let _ = events.try_send(ScheduleEvent::Idle);
        tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            request = commands.recv() => match request {
                Ok(request) => queue.push_back(request),
                Err(_) => return Ok(()),
            },
        }
    }
}

async fn process_requests(
    worker: &DesktopSchedule,
    commands: &async_channel::Receiver<McpCommand>,
    changed: &tokio::sync::Notify,
    queue: &mut VecDeque<McpCommand>,
) -> bool {
    let mut active = false;
    loop {
        let command = match queue.pop_front() {
            Some(request) => request,
            None => tokio::select! {
                incoming = commands.recv() => match incoming {
                    Ok(command) => command,
                    Err(_) => return false,
                },
                _ = changed.notified() => {active=false; continue;},
                _ = tokio::time::sleep(Duration::from_secs(2)), if !active => {
                    // The plugin also counts ongoing deliveries of completed
                    // tasks. The on-disk status alone cannot decide shutdown.
                    if commands.sender_count() > 1 {continue;}
                    match worker.request(json!({"operation":"active"})).await {
                        Ok(Value::Bool(false)) => return true,
                        Ok(Value::Bool(true)) => active=true,
                        _ => {}
                    }
                    continue;
                }
            },
        };
        active = false;
        let McpCommand::Request { id, request, reply } = command else {
            continue;
        };
        let result = worker.request(request);
        tokio::pin!(result);
        loop {
            tokio::select! {
                result = &mut result => {
                    let _ = reply.send(result.map(|value| (!value.is_null()).then_some(value)));
                    break;
                }
                incoming = commands.recv() => match incoming {
                    Ok(McpCommand::Cancel(key)) if key == id => break,
                    Ok(McpCommand::Cancel(key)) => queue.retain(|item| !matches!(item, McpCommand::Request { id, .. } if id == &key)),
                    Ok(request) => queue.push_back(request),
                    Err(_) => return false,
                }
            }
        }
    }
}

pub(super) fn tasks(channel: &McpChannel, deletion: Option<(String, String)>) -> io::Result<Value> {
    let cancel = Cancellation::default();
    let request = |value| channel.request(value, Some(Duration::from_secs(20)), &cancel);
    if let Some((session, id)) = deletion {
        let current = request(json!({"operation":"view","id":id}))?;
        if current["ok"] != true
            || !crate::conversation::schedule_task_involves(&current["value"], &session)
        {
            return Ok(json!({"ok":false}));
        }
        return request(json!({"operation":"delete","id":id}));
    }
    request(json!({"operation":"tasks"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn recovery_rejects_queued_and_late_writes_from_old_handles() {
        let (old, mut receiver) = async_channel::unbounded();
        let write = || {
            let (reply, response) = mpsc::channel();
            (
                McpCommand::Request {
                    id: "edit".into(),
                    request: json!({"operation":"panel","method":"edit"}),
                    reply,
                },
                response,
            )
        };
        let (queued, first) = write();
        let mut queue = VecDeque::from([queued]);
        let (pending, second) = write();
        assert!(old.try_send(pending).is_ok());
        let late = old.clone();
        let current = replace_commands(&mut receiver, &mut queue);
        assert!(queue.is_empty());
        for response in [first, second] {
            assert!(matches!(
                response.try_recv(),
                Err(mpsc::TryRecvError::Disconnected)
            ));
        }
        assert!(late.try_send(write().0).unwrap_err().is_closed());
        assert!(receiver.is_empty());
        assert!(current.try_send(write().0).is_ok());
        assert!(matches!(
            receiver.try_recv(),
            Ok(McpCommand::Request { .. })
        ));
    }

    #[test]
    #[ignore = "requires locked Desktop plugins"]
    fn installed_scoped_schedule() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let storage = root.path().join("official-desktop/storages");
        fs::create_dir_all(&storage)?;
        let task = |id, session| {
            json!({
                "record":{"id":id, "kind":"after", "title":"Schedule test", "prompt":"Local fixture schedule prompt", "afterSeconds":15,
                    "scheduledAt":"2099-01-01T00:00:00.000Z"},
                "involvedSessionIds":[session], "status":"active", "target":{"kind":"session","sessionId":session},
                "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
            })
        };
        let store = json!({"unit":{"name":"schedule","version":2}, "global":null, "tables":{"tasks":{
            "schedule-owned":task("schedule-owned", "own"), "schedule-foreign":task("schedule-foreign", "foreign"),
        }}});
        fs::write(storage.join("schedule.json"), serde_json::to_vec(&store)?)?;
        let (service, updates) = Scheduler::start(root.path())?;
        let channel = &service.channel;
        let run = || -> io::Result<()> {
            let cancel = Cancellation::default();
            let request = |args| channel.request(args, Some(Duration::from_secs(10)), &cancel);
            let catalog =
                request(json!({"operation":"catalog","includeSchedule":true,"preset":"standard"}))?;
            crate::stock_turn::verify_schedule(&catalog, Some("standard"))?;
            let generation = &catalog["definitions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["name"] == "schedule_list")
                .unwrap()["generation"];
            let result = request(
                json!({"operation":"execute","includeSchedule":true,"preset":"standard",
"rootSession":"parent","session":"child","parentSession":"parent","delegationDepth":1,"workspace":root.path(),
"name":"schedule_list","arguments":"{}","generation":generation,"callId":"child-list"}),
            )?;
            let value: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap())?;
            assert_eq!(value["code"], "subagent_session");
            let panel = |method: &str, input: Value| {
                request(json!({
                    "operation":"panel", "method":method, "input":input
                }))
            };
            assert!(panel("resolveTarget", json!({})).is_err());
            assert_eq!(panel("deliveryLimits", json!({}))?["ok"], true);
            let history = panel("history", json!({"id":"schedule-owned","limit":10}))?;
            assert_eq!(history["ok"], true, "{history}");
            let paused = panel(
                "edit",
                json!({"id":"schedule-owned","action":"update",
                "patch":{"active":false},"expectedUpdatedAt":"2026-01-01T00:00:00.000Z"}),
            )?;
            assert_eq!(paused["ok"], true, "{paused}");
            assert_eq!(
                request(json!({"operation":"view","id":"schedule-owned"}))?["value"]["status"],
                "paused"
            );
            assert_eq!(tasks(channel, None)?["value"].as_array().unwrap().len(), 2);
            assert_eq!(
                tasks(channel, Some(("own".into(), "schedule-foreign".into())))?["ok"],
                false
            );
            let deleted = tasks(channel, Some(("own".into(), "schedule-owned".into())))?;
            assert_eq!(deleted["value"]["deleted"], true, "{deleted}");
            assert_eq!(tasks(channel, None)?["value"][0]["id"], "schedule-foreign");
            assert_eq!(
                tasks(channel, Some(("foreign".into(), "schedule-foreign".into())))?["ok"],
                true
            );
            let start = std::time::Instant::now();
            while !matches!(updates.try_recv(), Ok(ScheduleEvent::Idle)) {
                assert!(
                    start.elapsed() < Duration::from_secs(8),
                    "idle scheduler not released"
                );
                std::thread::sleep(Duration::from_millis(25));
            }
            assert_eq!(tasks(channel, None)?["value"], json!([]));
            Ok(())
        };
        let result = run();
        let finished = service.finished.clone();
        drop(service);
        let _ = finished.recv_blocking();
        while let Ok(event) = updates.try_recv() {
            if let ScheduleEvent::Closed(result) = event {
                result?;
            }
        }
        result
    }

    #[test]
    #[ignore = "requires locked Desktop plugins"]
    fn installed_scoped_schedule_delivery() -> io::Result<()> {
        delivery(false, "standard")?;
        delivery(true, "standard")?;
        delivery(true, "custom")
    }

    fn delivery(create_new: bool, preset: &str) -> io::Result<()> {
        use crate::compatibility_turns::{ActionResult, ScheduleRequest};
        use dshr_agent_core::InteractiveSessions;
        let root = tempfile::tempdir()?;
        let storage = root.path().join("official-desktop/storages");
        fs::create_dir_all(&storage)?;
        let store = InteractiveSessions::open(&root.path().join("sessions"))?;
        let workspace = root.path().join("work");
        let id = "session-fixture";
        let target = if create_new {
            json!({"kind":"new_once","sessionId":id,"create":{"agentPreset":preset,"cwd":workspace}})
        } else {
            store.create_scheduled_session(&workspace, id, Some("standard"))?;
            json!({"kind":"session","sessionId":id})
        };
        let table = json!({"unit":{"name":"schedule","version":2},"global":null,"tables":{"tasks":{"schedule-now":{
            "record":{"id":"schedule-now","kind":"after","title":"Scheduled title","prompt":"Scoped delivery","afterSeconds":15,"scheduledAt":"2026-01-01T00:00:15.000Z"},
            "involvedSessionIds":[id],"status":"active","target":target,
            "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z"
        }}}});
        let file = storage.join("schedule.json");
        fs::write(&file, serde_json::to_vec(&table)?)?;
        if preset == "custom" {
            let profile = root.path().join("official-desktop/profiles/desktop");
            fs::create_dir_all(&profile)?;
            fs::write(
                profile.join("cordis.patch.yml"),
                r#"
- insert:
    - id: preset-custom
      name: '@deepseek-ai/dsh-agent-preset'
      config: { id: custom, plugins: [] }
"#,
            )?;
        }
        let (service, updates) = Scheduler::start(root.path())?;
        let start = std::time::Instant::now();
        let mut count = 0;
        loop {
            if start.elapsed() > Duration::from_secs(10) {
                panic!("no delivery: {}", fs::read_to_string(&file)?);
            }
            match updates.try_recv() {
                Ok(ScheduleEvent::Request {
                    session_id,
                    request,
                    reply,
                }) => {
                    assert_eq!(session_id, id);
                    let receipt = match request {
                        ScheduleRequest::Reservation {
                            cwd,
                            agent_preset,
                            create,
                        } => {
                            assert!(create_new);
                            assert_eq!(cwd.as_ref(), Some(&workspace));
                            assert_eq!(agent_preset.as_deref(), Some(preset));
                            if let Some(value) = create {
                                assert_eq!(value.preset, agent_preset);
                                store.create_scheduled_session(
                                    &workspace,
                                    id,
                                    value.preset.as_deref(),
                                )?;
                            }
                            ActionResult::Accepted
                        }
                        ScheduleRequest::Snapshot if store.scheduled_target_stat(id)?.is_none() => {
                            ActionResult::WorkspaceNotFound
                        }
                        ScheduleRequest::Snapshot => {
                            let (pending, titled) =
                                store.scheduled_reminder_snapshot(&workspace, id)?;
                            ActionResult::ScheduleSnapshot {
                                pending,
                                titled,
                                running: false,
                            }
                        }
                        ScheduleRequest::Deliver { reminder } => {
                            count += 1;
                            assert!(reminder.text.contains("Scoped delivery"));
                            ActionResult::ScheduleCommitted(
                                store.admit_scheduled_reminder(&workspace, id, &reminder)?,
                            )
                        }
                        ScheduleRequest::Target => {
                            ActionResult::ScheduleTarget(store.scheduled_target_stat(id)?)
                        }
                        _ => panic!("unexpected request"),
                    };
                    reply.send(receipt).ok().unwrap();
                }
                Ok(ScheduleEvent::Closed(result)) => {
                    result?;
                    panic!("early shutdown");
                }
                _ => {
                    if count > 0
                        && serde_json::from_slice::<Value>(&fs::read(&file)?)?["tables"]["tasks"]["schedule-now"]
                            ["status"]
                            != "active"
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        assert_eq!(count, 1);
        let finished = service.finished.clone();
        drop(service);
        let _ = finished.recv_blocking();
        let (service, updates) = Scheduler::start(root.path())?;
        let saved = tasks(&service.channel, None)?;
        assert_ne!(saved["value"][0]["status"], "active");
        assert!(!matches!(
            updates.try_recv(),
            Ok(ScheduleEvent::Request { .. })
        ));
        let finished = service.finished.clone();
        drop(service);
        let _ = finished.recv_blocking();
        let (pending, titled) = store.scheduled_reminder_snapshot(&workspace, id)?;
        assert_eq!(titled, create_new);
        assert_eq!(pending.len(), 1);
        Ok(())
    }
}
