#![cfg(windows)]

use std::cell::Cell;
use std::io;

use dshr_agent_core::{
    Agent, Cancellation, InputPlacement, InteractiveInput, InteractiveSessions, InteractiveTurn,
    Model, ModelDelta, ModelInput, ModelOutput, ModelRequestMetadata, Notification,
    PersistenceBackend, QueueAction, QueueActionResult, ReasoningEffort, ScriptedModel, Session,
    SessionLocation, SubmittedContent, SubmittedPrompt, Tool, ToolCall, ToolDefinition,
    ToolExecution, ToolReply, ToolUpdate, TurnOutcome, new_id, run_interactive_turn,
};
use dshr_session_log::{Encoding, SessionPersistence};
use serde_json::json;

#[test]
fn reserved_schedule_destination_reuses_the_root_and_preserves_its_preset_and_title()
-> io::Result<()> {
    use dshr_agent_core::{ScheduleAdmission, ScheduledReminder};

    let root = std::env::temp_dir().join(format!("dshr-schedule-create-{}", new_id()?));
    let workspace = root.join("workspace");
    let data_dir = root.join("sessions");
    let sessions = InteractiveSessions::open(&data_dir)?;
    let id = "session-reserved-for-schedule";
    sessions.create_scheduled_session(&workspace, id, Some("original-preset"))?;
    let reopened = InteractiveSessions::open(&data_dir)?;
    reopened.create_scheduled_session(&workspace, id, Some("different-preset"))?;
    assert_eq!(reopened.scheduled_session_workspace(id)?, workspace);
    assert!(reopened.create_scheduled_session(&root, id, None).is_err());
    assert_eq!(
        reopened.history(&workspace, id)?.agent_preset.as_deref(),
        Some("original-preset")
    );
    let reminder: ScheduledReminder = serde_json::from_value(json!({
        "messageId": "reserved-reminder", "text": "first delivery", "title": {"text": "计划 · 早上", "maxBytes": 80}
    }))?;
    assert_eq!(
        reopened.admit_scheduled_reminder(&workspace, id, &reminder)?,
        ScheduleAdmission::Pending
    );
    assert_eq!(
        reopened.title(&workspace, id)?.unwrap().title,
        "计划 · 早上"
    );
    reopened.rename(&workspace, id, "用户重命名", 80)?;
    assert_eq!(
        reopened.admit_scheduled_reminder(&workspace, id, &reminder)?,
        ScheduleAdmission::Pending
    );
    let (pending, titled) = reopened.scheduled_reminder_snapshot(&workspace, id)?;
    assert_eq!(pending.len(), 1);
    assert!(titled);
    assert_eq!(reopened.title(&workspace, id)?.unwrap().title, "用户重命名");
    assert_eq!(reopened.list()?.len(), 1);
    Ok(())
}

#[test]
fn schedule_admission_survives_reopen_and_runs_once_in_the_original_session() -> io::Result<()> {
    use dshr_agent_core::{
        InteractivePermissionPreset, InteractivePresetTurn, ScheduleAdmission, ScheduledReminder,
        run_interactive_schedule_wake,
    };

    let root = std::env::temp_dir().join(format!("dshr-schedule-{}", new_id()?));
    let workspace = root.join("workspace");
    let other = root.join("other");
    let data_dir = root.join("sessions");
    let script = root.join("model.json");
    std::fs::create_dir_all(&workspace)?;
    std::fs::create_dir_all(&other)?;
    std::fs::write(
        &script,
        r#"[{"text":["first reminder done"]},{"text":["second reminder done"]}]"#,
    )?;
    let sessions = InteractiveSessions::open(&data_dir)?;
    let id = "scheduled-target";
    sessions.save_draft(&workspace, id)?;
    assert_eq!(sessions.scheduled_session_workspace(id)?, workspace);
    assert_eq!(
        sessions
            .scheduled_session_workspace("missing-session")
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    let prepare = |message_id: &str, text: &str| ScheduledReminder {
        message_id: message_id.into(),
        text: text.into(),
        title: None,
    };
    let first = prepare("original-reminder-id", "第一次提醒");
    let next = prepare("original-next-id", "第二次提醒");
    assert_eq!(
        sessions.admit_scheduled_reminder(&workspace, id, &first)?,
        ScheduleAdmission::Pending
    );
    let sessions = InteractiveSessions::open(&data_dir)?;
    assert_eq!(
        sessions.admit_scheduled_reminder(&workspace, id, &first)?,
        ScheduleAdmission::Pending
    );
    assert!(
        sessions
            .admit_scheduled_reminder(&workspace, id, &prepare(&first.message_id, "不同的内容"))
            .is_err()
    );
    assert!(
        sessions
            .admit_scheduled_reminder(&other, id, &first)
            .is_err()
    );
    assert!(
        sessions
            .admit_scheduled_reminder(&workspace, "missing-session", &first)
            .is_err()
    );
    assert_eq!(sessions.history(&workspace, id)?.queued_turns.len(), 1);

    let request = |input| InteractiveTurn {
        data_dir: data_dir.clone(),
        dsh_home: root.join("home"),
        workspace: workspace.clone(),
        session_id: id.into(),
        prompt: String::new(),
        submitted_prompt: None,
        model: None,
        default_model: None,
        default_permission: Some(InteractivePermissionPreset::ReadOnly),
        input: Some(input),
        managed_provider_home: None,
        desktop_image_runtime: None,
        scripted_model: Some(script.clone()),
        allowed_tools: Default::default(),
    };
    let cancellation = Cancellation::default();
    assert_eq!(
        run_interactive_schedule_wake(
            request(InteractiveInput::default()),
            "unknown-id",
            |_, _| panic!("a stale wake must leave the queued reminder alone"),
            &cancellation,
            &mut |_| Ok(()),
            None,
        )?,
        TurnOutcome::Completed
    );
    let input = InteractiveInput::default();
    let mut pending = None;
    let mut duplicate = None;
    assert_eq!(
        run_interactive_schedule_wake(
            request(input.clone()),
            &first.message_id,
            |_, _| Ok(InteractivePresetTurn {
                default_preset: None,
                allowed_tools: None,
                goal_tools: Default::default(),
                team: None,
                plan_section: None,
                todo_parallel: None,
                present_max_files: None,
                workspace_changes: None,
                skills: None,
                workspace_dependencies: None,
                office: None,
                questions: None,
                web: None,
                shell: None,
                shell_sessions: None,
                title_tasks: None,
                delegation: None,
                ptc: None,
                mcp: None,
            }),
            &cancellation,
            &mut |notification| {
                if let Notification::Text {
                    text: "first reminder done",
                    ..
                } = notification
                {
                    duplicate = Some(input.admit_scheduled_reminder(first.clone())?);
                    let mut receipt = input.admit_scheduled_reminder(next.clone())?;
                    assert!(matches!(
                        receipt.try_recv(),
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                    ));
                    pending = Some(receipt);
                }
                Ok(())
            },
            None,
        )?,
        TurnOutcome::Completed
    );
    assert_eq!(
        duplicate
            .expect("duplicate sent")
            .blocking_recv()
            .map_err(io::Error::other)??,
        ScheduleAdmission::AlreadyAdmitted
    );
    assert_eq!(
        pending
            .expect("new reminder sent")
            .blocking_recv()
            .map_err(io::Error::other)??,
        ScheduleAdmission::Pending
    );
    let history = sessions.history(&workspace, id)?;
    assert!(history.queued_turns.is_empty());
    let log = sessions.committed_log(&workspace, id)?;
    let messages = log
        .events()
        .iter()
        .filter_map(|event| {
            let message = &event["data"];
            (event["type"] == "user/message" && message["source"]["kind"] == "schedule")
                .then_some(message)
        })
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 2);
    for (message, reminder) in messages.into_iter().zip([&first, &next]) {
        assert_eq!(message["id"], reminder.message_id);
        assert_eq!(message["content"][0]["text"], reminder.text);
    }
    assert_eq!(
        sessions.admit_scheduled_reminder(&workspace, id, &next)?,
        ScheduleAdmission::AlreadyAdmitted
    );
    std::fs::remove_dir_all(root)
}

#[test]
fn dismissed_plan_review_leaves_the_user_selection_for_the_next_request() -> io::Result<()> {
    use dshr_agent_core::{
        InteractivePresetTurn, PlanCommand, PlanReviewDecision, run_armed_interactive_goal,
        run_interactive_turn_with_preset,
    };
    let root = std::env::temp_dir().join(format!("dshr-desktop-plan-{}", new_id()?));
    let workspace = root.join("workspace");
    let data_dir = root.join("sessions");
    let script = root.join("first.json");
    let next_script = root.join("next.json");
    std::fs::create_dir_all(&workspace)?;
    std::fs::write(
        &script,
        r##"[{"calls":[{"name":"exit_plan_mode","arguments":{"plan":"# Fixture\nInspect the workspace."}}]}]"##,
    )?;
    std::fs::write(&next_script, r#"[{"text":["continue"]}]"#)?;
    let store = InteractiveSessions::open(&data_dir)?;
    let command = |text: &str| PlanCommand {
        raw_input: text.into(),
        attachments: vec![],
        attachment_error: None,
    };
    let receipt = store.execute_plan_command(&workspace, "plan", command(" Describe the work"))?;
    assert!(receipt.status.active && receipt.queued);
    let request = |prompt: &str, script, input| InteractiveTurn {
        data_dir: data_dir.clone(),
        dsh_home: root.join("home"),
        workspace: workspace.clone(),
        session_id: "plan".into(),
        prompt: prompt.into(),
        model: None,
        default_model: None,
        default_permission: None,
        input: Some(input),
        submitted_prompt: None,
        managed_provider_home: None,
        desktop_image_runtime: None,
        scripted_model: Some(script),
        allowed_tools: Default::default(),
    };
    let preset = || InteractivePresetTurn {
        default_preset: None,
        allowed_tools: None,
        goal_tools: Default::default(),
        team: None,
        plan_section: Some("Only plan until approved.".into()),
        todo_parallel: None,
        present_max_files: None,
        workspace_changes: None,
        skills: None,
        workspace_dependencies: None,
        office: None,
        questions: None,
        web: None,
        shell: None,
        shell_sessions: None,
        title_tasks: None,
        delegation: None,
        ptc: None,
        mcp: None,
    };
    let input = InteractiveInput::default();
    let mut pending = None;
    let mut closed = false;
    assert_eq!(
        run_armed_interactive_goal(
            request("", script, input.clone()),
            |_, _| Ok(preset()),
            &Cancellation::default(),
            &mut |event| {
                match event {
                    Notification::PlanReview { reply, .. } => {
                        pending = Some(input.execute_plan_command(command(" off"))?);
                        reply
                            .send(PlanReviewDecision::Dismiss)
                            .map_err(io::Error::other)?;
                    }
                    Notification::PlanReviewClosed(_) => closed = true,
                    _ => (),
                }
                Ok(())
            },
            None
        )?,
        TurnOutcome::Completed
    );
    assert!(closed);
    let receipt = pending
        .expect("plan command during review")
        .blocking_recv()
        .map_err(io::Error::other)??;
    assert!(receipt.status.active && receipt.status.pending);
    let plan = store.history(&workspace, "plan")?.plan;
    assert!(plan.active && plan.pending);
    assert_eq!(
        run_interactive_turn_with_preset(
            request(
                "Continue normally",
                next_script,
                InteractiveInput::default()
            ),
            |_, _| Ok(preset()),
            &Cancellation::default(),
            &mut |_| Ok(()),
            None
        )?,
        TurnOutcome::Completed
    );
    let plan = store.history(&workspace, "plan")?.plan;
    assert!(!plan.active && !plan.pending);
    let log = store.committed_log(&workspace, "plan")?;
    assert!(log.events().iter().any(|event| {
        event["type"] == "tool/result"
            && event["data"]["message"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("dismissed the plan review"))
    }));
    std::fs::remove_dir_all(root)
}

#[test]
fn submitted_prompt_persists_the_official_request_identity_once() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("dshr-submitted-{}", new_id()?));
    let workspace = root.join("workspace");
    let data_dir = root.join("sessions");
    let script = root.join("model.json");
    std::fs::create_dir_all(&workspace)?;
    std::fs::write(&script, r#"[{"text":["reply"]}]"#)?;
    let submitted = SubmittedPrompt {
        request_id: "web-request".into(),
        client_time_zone: Some("Asia/Shanghai".into()),
        content: vec![
            SubmittedContent::Text {
                text: "two ".into(),
            },
            SubmittedContent::Text {
                text: "blocks".into(),
            },
        ],
    };
    let store = SessionPersistence::new(&data_dir, Encoding::Zstandard)?;
    for duplicate in [false, true] {
        let mut admitted = false;
        let outcome = run_interactive_turn(
            InteractiveTurn {
                data_dir: data_dir.clone(),
                dsh_home: root.join("home"),
                workspace: workspace.clone(),
                session_id: "selected".into(),
                prompt: submitted.text(),
                submitted_prompt: Some(submitted.clone()),
                model: None,
                default_model: None,
                default_permission: None,
                input: Some(InteractiveInput::default()),
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script.clone()),
                allowed_tools: Default::default(),
            },
            &Cancellation::default(),
            &mut |event| {
                if let Notification::Committed { event, .. } = event {
                    if event["type"] == "agent/inbox/spliced"
                        && event["data"]["inserted"][0]["source"]["rpcId"] == "web-request"
                    {
                        admitted = true;
                    }
                    if event["type"] == "user/message" {
                        assert!(admitted, "the inbox commit precedes execution");
                    }
                }
                Ok(())
            },
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(admitted, !duplicate);
    }
    let log = store.read("selected", None)?;
    let messages: Vec<_> = log
        .events()
        .iter()
        .filter(|event| event["type"] == "user/message")
        .collect();
    let [message] = messages.as_slice() else {
        panic!("the retried RPC must create exactly one user message");
    };
    assert_eq!(
        message["data"]["source"],
        json!({"kind": "user", "rpcId": "web-request", "clientTimeZone": "Asia/Shanghai"})
    );
    assert_eq!(
        message["data"]["content"],
        json!([{"type": "text", "text": "two "}, {"type": "text", "text": "blocks"}])
    );
    std::fs::remove_dir_all(root)
}

#[test]
fn interactive_input_queues_new_turns_and_steers_next_steps() -> io::Result<()> {
    use dshr_agent_core::{GoalCommand, GoalCommandResult, GoalSettings};

    let root = std::env::temp_dir().join(format!("dshr-interactive-{}", new_id()?));
    let workspace = root.join("workspace");
    let data_dir = root.join("sessions");
    let script = root.join("model.json");
    std::fs::create_dir_all(&workspace)?;
    std::fs::write(
        &script,
        r#"[{"text":["opening"]},{"text":["steered"]},{"text":["queued"]}]"#,
    )?;
    let request = |prompt: &str, input: InteractiveInput| InteractiveTurn {
        data_dir: data_dir.clone(),
        dsh_home: root.join("home"),
        workspace: workspace.clone(),
        session_id: "inbox".into(),
        prompt: prompt.into(),
        submitted_prompt: None,
        model: None,
        default_model: None,
        default_permission: None,
        input: Some(input),
        managed_provider_home: None,
        desktop_image_runtime: None,
        scripted_model: Some(script.clone()),
        allowed_tools: Default::default(),
    };
    let input = InteractiveInput::default();
    let cancellation = Cancellation::default();
    let mut confirmations = Vec::new();
    let mut busy_compaction = None;
    let mut goal_command = None;
    let mut command_events = Vec::new();
    let outcome = run_interactive_turn(
        request("first", input.clone()),
        &cancellation,
        &mut |event| {
            if let Notification::Text {
                text: "opening", ..
            } = event
            {
                busy_compaction = Some(input.reject_busy_compaction(String::new(), false)?);
                goal_command = Some(input.execute_goal_command(
                    GoalCommand {
                        raw_input: " edit".into(),
                        attachments: Vec::new(),
                        attachment_error: None,
                    },
                    GoalSettings {
                        max_rounds: 1,
                        blocked_after: 1,
                        auto_continue: false,
                    },
                )?);
                let saved = input.submit("original", InputPlacement::Queue)?;
                confirmations.push(input.update_confirmed(
                    saved,
                    QueueAction::Edit {
                        texts: vec!["queued ".into(), "edit".into()],
                    },
                )?);
                let removed = input.submit("remove me", InputPlacement::Queue)?;
                confirmations.push(input.update_confirmed(removed.clone(), QueueAction::Remove)?);
                confirmations.push(input.update_confirmed(removed, QueueAction::Remove)?);
                let promoted = input.submit("promoted", InputPlacement::Queue)?;
                confirmations.push(input.update_confirmed(promoted.clone(), QueueAction::Steer)?);
                confirmations.push(input.update_confirmed(promoted, QueueAction::Steer)?);
                input.submit("direct steer", InputPlacement::Steer)?;
                assert!(matches!(
                    confirmations[0].try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                ));
            }
            if let Notification::Committed { event, .. } = event
                && matches!(event["type"].as_str(), Some("command/run" | "command/done"))
            {
                command_events.push(event.clone());
            }
            Ok(())
        },
        None,
    )?;
    assert_eq!(outcome, TurnOutcome::Completed);
    let goal = goal_command
        .expect("the active turn receives /goal")
        .blocking_recv()
        .map_err(io::Error::other)??;
    assert!(matches!(goal.result, GoalCommandResult::Error(_)));
    let goal_events: Vec<_> = command_events
        .iter()
        .filter(|event| event["data"]["commandId"] == goal.command_id)
        .collect();
    assert_eq!(goal_events, [&goal.run, &goal.done]);
    let compact = busy_compaction
        .expect("the active turn receives /compact")
        .blocking_recv()
        .map_err(io::Error::other)??;
    assert_eq!(compact["kind"], "error");
    assert!(
        compact["text"]
            .as_str()
            .unwrap()
            .contains("agent is not idle")
    );
    let committed = InteractiveSessions::open(&data_dir)?.committed_log(&workspace, "inbox")?;
    assert!(
        !committed
            .events()
            .iter()
            .any(|event| event["type"] == "compaction/start")
    );
    assert!(
        committed
            .events()
            .iter()
            .any(|event| event["type"] == "command/done" && event["data"] == compact)
    );
    assert_eq!(
        confirmations
            .into_iter()
            .map(|result| result.blocking_recv().unwrap())
            .collect::<Vec<_>>(),
        [
            QueueActionResult::Applied,
            QueueActionResult::Applied,
            QueueActionResult::Missing,
            QueueActionResult::Applied,
            QueueActionResult::SteerUnavailable,
        ]
    );
    assert!(input.submit("settled", InputPlacement::Queue).is_err());
    let storage = SessionPersistence::new(&data_dir, Encoding::Zstandard)?;
    let log = storage.read("inbox", None)?;
    let mut position = (0, 0);
    let mut delivered = Vec::new();
    for event in log.events() {
        match event["type"].as_str() {
            Some("step/start") => {
                position = (
                    event["data"]["turn"].as_u64().unwrap(),
                    event["data"]["step"].as_u64().unwrap(),
                );
            }
            Some("user/message") => {
                delivered.push((
                    position,
                    event["data"]["content"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|block| block["text"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                ));
            }
            _ => {}
        }
    }
    assert_eq!(
        delivered,
        [
            ((1, 1), vec!["first"]),
            ((1, 2), vec!["promoted"]),
            ((1, 2), vec!["direct steer"]),
            ((2, 1), vec!["queued ", "edit"]),
        ]
    );

    let input = InteractiveInput::default();
    let cancel = Cancellation::default();
    let outcome = run_interactive_turn(
        request("before stop", input.clone()),
        &cancel,
        &mut |event| {
            if let Notification::Text {
                text: "opening", ..
            } = event
            {
                input.submit("keep for later", InputPlacement::Queue)?;
                cancel.cancel();
            }
            Ok(())
        },
        None,
    )?;
    assert_eq!(outcome, TurnOutcome::Aborted);
    let sessions = InteractiveSessions::open(&data_dir)?;
    let reopened = sessions.history(&workspace, "inbox")?;
    let [pending] = reopened.queued_turns.as_slice() else {
        panic!("Stop should save one queued message");
    };
    assert_eq!(pending["content"][0]["text"], "keep for later");
    let item = pending["id"].as_str().unwrap();
    assert_eq!(
        sessions
            .update_queue(&workspace, "inbox", item, QueueAction::Steer)?
            .0,
        QueueActionResult::SteerUnavailable
    );
    assert_eq!(
        sessions
            .update_queue(
                &workspace,
                "inbox",
                item,
                QueueAction::edit("edited while idle".into())
            )?
            .0,
        QueueActionResult::Applied
    );
    let outcome = run_interactive_turn(
        request("wake the queue", InteractiveInput::default()),
        &Cancellation::default(),
        &mut |_| Ok(()),
        None,
    )?;
    assert_eq!(outcome, TurnOutcome::Completed);
    let reopened = sessions.history(&workspace, "inbox")?;
    assert!(reopened.queued_turns.is_empty());
    let latest: Vec<_> = reopened
        .surface
        .iter()
        .rev()
        .filter(|event| event["type"] == "user/message")
        .take(2)
        .map(|event| event["data"]["content"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(latest, ["wake the queue", "edited while idle"]);
    Ok(())
}

#[test]
fn interactive_turn_streams_and_reopens_the_cli_session_format() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("dshr-interactive-{}", new_id()?));
    let workspace = root.join("workspace");
    let data_dir = root.join("sessions");
    let script = root.join("model.json");
    std::fs::create_dir_all(&workspace)?;
    std::fs::write(&script, r#"[{"text":["first ","second"]}]"#)?;

    for (prompt, should_cancel) in [("first prompt", false), ("continue", true)] {
        let cancellation = Cancellation::default();
        let mut text = String::new();
        let outcome = run_interactive_turn(
            InteractiveTurn {
                data_dir: data_dir.clone(),
                dsh_home: root.join("home"),
                workspace: workspace.clone(),
                session_id: "interactive".into(),
                prompt: prompt.into(),
                submitted_prompt: None,
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script.clone()),
                allowed_tools: Default::default(),
            },
            &cancellation,
            &mut |event| {
                if let Notification::Text { text: delta, .. } = event {
                    text.push_str(delta);
                    if should_cancel {
                        cancellation.cancel();
                    }
                }
                Ok(())
            },
            None,
        )?;
        if should_cancel {
            assert_eq!(outcome, TurnOutcome::Aborted);
            assert_eq!(text, "first ");
        } else {
            assert_eq!(outcome, TurnOutcome::Completed);
            assert_eq!(text, "first second");
        }
    }

    let storage = SessionPersistence::new(&data_dir, Encoding::Zstandard)?;
    let history = storage.read("interactive", None)?;
    assert_eq!(
        history
            .events()
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .count(),
        2
    );
    let sessions = InteractiveSessions::open(&data_dir)?;
    let catalog = sessions.list()?;
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, "interactive");
    assert_eq!(catalog[0].workspace, workspace);
    let opened = sessions.history(&workspace, "interactive")?;
    assert_eq!(
        opened.through_seq,
        history.events().last().unwrap()["seq"].as_u64()
    );
    assert_eq!(
        opened
            .surface
            .iter()
            .filter(|event| event["type"] == "user/message")
            .count(),
        2
    );
    assert_eq!(
        opened
            .surface
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .count(),
        2
    );

    let denied = sessions.history(&root, "interactive");
    assert!(denied.is_err());
    let location = SessionLocation::new(
        PersistenceBackend::Rust(storage),
        &workspace,
        "interactive".to_owned(),
        true,
    )?;
    let writer = Session::open_existing(location)?;
    assert!(
        sessions
            .set_permission(&workspace, "interactive", "read-only")
            .is_err()
    );
    assert!(
        sessions
            .set_model(
                &workspace,
                "interactive",
                "deepseek-v4-pro",
                Some(ReasoningEffort::High),
                None,
            )
            .is_err()
    );
    drop(writer);

    let state = sessions.set_permission(&workspace, "interactive", "read-only")?;
    assert_eq!(state.current_value, "read-only");
    assert_eq!(state.sandbox.name(), "read-only");
    let changed = sessions.history(&workspace, "interactive")?;
    assert!(changed.through_seq > opened.through_seq);
    assert_eq!(changed.permission.current_value, state.current_value);
    assert_eq!(changed.surface, opened.surface);
    sessions.set_permission(&workspace, "interactive", "read-only")?;
    assert_eq!(
        sessions.history(&workspace, "interactive")?.through_seq,
        changed.through_seq
    );
    let model = sessions.set_model(
        &workspace,
        "interactive",
        "deepseek-v4-pro",
        Some(ReasoningEffort::High),
        None,
    )?;
    let selected = sessions.history(&workspace, "interactive")?;
    assert_eq!(model.provider, "deepseek-official");
    assert_eq!(model.model, "deepseek-v4-pro");
    assert_eq!(model.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(selected.model.as_ref(), Some(&model));
    assert_eq!(selected.surface, changed.surface);
    sessions.set_model(
        &workspace,
        "interactive",
        "deepseek-v4-pro",
        Some(ReasoningEffort::High),
        None,
    )?;
    assert_eq!(
        sessions.history(&workspace, "interactive")?.through_seq,
        selected.through_seq
    );
    assert_eq!(
        sessions
            .rename(&workspace, "interactive", " \t\u{200b}", 80)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(
        sessions
            .rename(&root, "interactive", "wrong workspace", 80)
            .is_err()
    );
    let title = sessions.rename(&workspace, "interactive", " \t中 文　😀😀\u{202e} ", 11)?;
    assert_eq!(title.title, "中 文");
    assert_eq!(
        sessions.title(&workspace, "interactive")?.as_ref(),
        Some(&title)
    );
    assert_eq!(
        sessions.history(&workspace, "interactive")?.title,
        Some(title)
    );
    let log = sessions.history(&workspace, "interactive")?;
    assert_eq!(log.surface, selected.surface);
    Ok(())
}

struct CheckpointModel<'a> {
    scripted: ScriptedModel,
    readback: &'a SessionLocation,
    requests: usize,
}

impl Model for CheckpointModel<'_> {
    fn provider(&self) -> &str {
        self.scripted.provider()
    }

    fn name(&self) -> &str {
        self.scripted.name()
    }

    fn request_metadata(&self) -> Option<ModelRequestMetadata> {
        Some(ModelRequestMetadata {
            reasoning_effort: Some("off".into()),
            uses_default_effort: false,
            max_tokens: Some(128),
            context_window: 4096,
            system_prompt_in_history: true,
            tool_update: ToolUpdate::LeadingOnly,
        })
    }

    fn stream(
        &mut self,
        input: ModelInput<'_>,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        let durable = self.readback.read()?;
        let events = durable.events();
        assert_eq!(events, input.events);
        assert!(events.iter().any(|event| event["type"] == "request/header"));
        assert!(events.iter().any(|event| event["type"] == "user/message"));
        assert_eq!(
            events
                .iter()
                .filter(|event| event["type"] == "step/end")
                .count(),
            self.requests
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event["type"] == "tool/result")
                .count(),
            self.requests * 2
        );
        self.requests += 1;
        self.scripted.stream(input, cancellation, emit)
    }
}

#[test]
fn model_and_top_level_tools_see_durable_checkpoints() -> io::Result<()> {
    for encoding in [Encoding::Jsonl, Encoding::Zstandard] {
        let root = std::env::temp_dir().join(format!("dshr-checkpoint-{}", new_id()?));
        let location = || {
            SessionLocation::new(
                PersistenceBackend::Rust(SessionPersistence::new(&root, encoding)?),
                &root,
                "checkpoint".into(),
                true,
            )
        };
        let readback = location()?;
        let mut session = Session::open(location()?)?;
        let mut model = CheckpointModel {
            scripted: ScriptedModel::read(
                br#"[{"calls":[{"name":"probe","arguments":{}},{"name":"probe","arguments":{}}]},{"text":["done"]}]"#
                    .as_slice(),
            )?,
            readback: &readback,
            requests: 0,
        };
        let mut dispatched = 0;
        let mut probe = |active: &mut Session, call: &ToolCall, _: &Cancellation| {
            let durable = readback.read()?;
            let events = durable.events();
            assert_eq!(events, active.events());
            let recorded = events.last().expect("committed top-level tool invocation");
            assert_eq!(recorded["type"], "tool/call");
            assert_eq!(recorded["data"]["callId"], call.id);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["type"] == "tool/result")
                    .count(),
                dispatched
            );
            dispatched += 1;
            Ok(ToolReply::text("checked".into(), None))
        };
        let mut tools = [Tool {
            definition: ToolDefinition {
                name: "probe".into(),
                description: "Check committed tool dispatch.".into(),
                input_schema: json!({"type": "object"}),
            },
            execute: ToolExecution::External(&mut probe),
        }];
        assert_eq!(
            Agent::new(&mut model, &mut tools, &|_| true).run(
                &mut session,
                "Run the checkpoint fixture.",
                &[],
                &Cancellation::default(),
                &mut |_| Ok(()),
            )?,
            TurnOutcome::Completed,
        );
        assert_eq!(model.requests, 2);
        assert_eq!(dispatched, 2);
        assert_eq!(readback.read()?.events(), session.events());
        drop(session);
        std::fs::remove_dir_all(root)?;
    }
    Ok(())
}

#[test]
fn committed_first_dispatch_survives_cancellation_or_notification_failure() -> io::Result<()> {
    for fail_notification in [false, true] {
        let root = std::env::temp_dir().join(format!("dshr-dispatch-{}", new_id()?));
        let location = || {
            SessionLocation::new(
                PersistenceBackend::Rust(SessionPersistence::new(&root, Encoding::Zstandard)?),
                &root,
                "dispatch".into(),
                true,
            )
        };
        let mut session = Session::open(location()?)?;
        let reader = location()?;
        let mut model = ScriptedModel::read(
            br#"[{"calls":[{"name":"first","arguments":{}},{"name":"second","arguments":{}}]}]"#
                .as_slice(),
        )?;
        let mut tools = ["first", "second"].map(|name| Tool {
            definition: ToolDefinition {
                name: name.into(),
                description: name.into(),
                input_schema: json!({"type":"object"}),
            },
            execute: ToolExecution::Native(|_, _, _| panic!("cancelled dispatch ran a tool")),
        });
        let authorization_checked = Cell::new(false);
        let authorize = |_: &str| {
            authorization_checked.set(true);
            true
        };
        let cancellation = Cancellation::default();
        let mut durable_call = None;
        let mut saw_dispatch_notification = false;
        let result = Agent::new(&mut model, &mut tools, &authorize).run(
            &mut session,
            "Run the fixture tools.",
            &[],
            &cancellation,
            &mut |notification| {
                if let Notification::Committed { event, .. } = notification {
                    if event["type"] == "assistant/message" {
                        let committed = reader.read()?;
                        let call = committed.events().last().expect("durable dispatch");
                        assert_eq!(call["type"], "tool/call");
                        assert_eq!(
                            call["seq"].as_u64(),
                            event["seq"].as_u64().map(|seq| seq + 1)
                        );
                        durable_call = Some(call["seq"].clone());
                        if fail_notification {
                            return Err(io::Error::other("fixture notification failure"));
                        }
                        cancellation.cancel();
                    }
                    if event["type"] == "tool/call" {
                        saw_dispatch_notification = true;
                    }
                }
                Ok(())
            },
        );
        assert!(!authorization_checked.get());
        assert_eq!(saw_dispatch_notification, !fail_notification);
        if fail_notification {
            assert_eq!(
                result.unwrap_err().to_string(),
                "fixture notification failure"
            );
        } else {
            assert_eq!(result?, TurnOutcome::Aborted);
        }
        drop(session);
        let reopened = Session::open_existing(location()?)?;
        let results: Vec<_> = reopened
            .events()
            .iter()
            .filter(|event| event["type"] == "tool/result")
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["data"]["error"]["code"], "TOOL_OUTCOME_UNKNOWN");
        assert_eq!(
            results[0]["sourceEventSeqs"],
            json!([durable_call.expect("durable first call")])
        );
        assert_eq!(results[1]["data"]["error"]["code"], "TOOL_NOT_STARTED");
        assert!(results[1].get("sourceEventSeqs").is_none());
        drop(reopened);
        std::fs::remove_dir_all(root)?;
    }
    Ok(())
}
