#![cfg(windows)]

use std::cell::Cell;
use std::io;

use dshr_agent_core::{
    Agent, Cancellation, Model, ModelDelta, ModelInput, ModelOutput, ModelRequestMetadata,
    Notification, PersistenceBackend, ScriptedModel, Session, SessionLocation, Tool, ToolCall,
    ToolDefinition, ToolExecution, ToolReply, ToolUpdate, TurnOutcome, new_id,
};
use dshr_session_log::{Encoding, SessionPersistence};
use serde_json::json;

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
