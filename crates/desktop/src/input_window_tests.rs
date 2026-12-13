use super::{Conversation, Node};
use crate::conversation::{
    code_highlights::CodeHighlights, react_host::hidden_window_size,
    react_tool_cards::wait_for_main_window,
};
use dshr_agent_core::{InteractiveSessions, InteractiveTurn, run_interactive_turn};
use gpui::{AppContext, AsyncApp, Bounds, WindowHandle, WindowOptions, point, px, size};
use serde_json::json;
use std::{fs, io, time::Instant};

#[path = "input_multi_window_tests.rs"]
mod multi_window;

async fn click(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
    model: bool,
    label: &'static str,
) -> io::Result<()> {
    fn find(tree: &Node, label: &str) -> Option<u32> {
        tree.find(|node| {
            node.handles("click")
                && (label.is_empty()
                    || node
                        .find(|text| text.text.as_deref().is_some_and(|v| v.contains(label)))
                        .is_some())
        })
        .map(|node| node.id)
    }
    let target = |this: &Conversation| {
        let trees = &this.react_input.controls.trees;
        let tree = if model {
            trees.model.as_ref()?
        } else {
            trees.permission.as_ref()?
        };
        let root = if label.is_empty() {
            tree
        } else {
            tree.find(|node| node.portal)?
        };
        find(root, label)
    };
    wait_for_main_window(window, cx, label, |this, _| target(this).is_some()).await?;
    window
        .update(cx, |this, _, _| {
            this.input_control_event(target(this).unwrap(), "click", json!({}))
        })
        .unwrap();
    Ok(())
}

#[test]
#[ignore = "requires the locked Windows Desktop archive and a hidden GPUI window"]
fn installed_core_controls_restore_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    fs::create_dir_all(home.join("official-desktop"))?;
    fs::write(
        home.join("official-desktop/.credentials.yaml"),
        "version: 1\nrefs:\n  DEEPSEEK_API_KEY: test-only\n",
    )?;
    // Keep the TempDir alive until GPUI drops the retained shell sessions.
    let script = root.path().join("reply.json");
    let (done, outcome) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1080.), px(740.)));
            let start = Instant::now();
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, app| {
                        app.new(|cx| {
                            let mut view = Conversation::with_location(
                                Ok(home.clone()),
                                Ok(workspace.clone()),
                                cx,
                            );
                            view.main_window = Some(window.window_handle());
                            view.refresh_sessions(true, cx);
                            view
                        })
                    },
                )
                .unwrap();
            let resize = window
                .update(app, |_, window, _| hidden_window_size(window, bounds.size))
                .unwrap();
            app.spawn(async move |cx| {
                let checked = async {
                    resize()?;
                    let ready = |this: &Conversation| {
                        let trees = &this.react_input.controls.trees;
                        !this.loading
                            && this.react_input.ready
                            && trees.model.is_some()
                            && trees.permission.is_some()
                    };
                    wait_for_main_window(window, cx, "blank controls", |this, _| ready(this))
                        .await?;
                    eprintln!("blank controls {:?}", start.elapsed());
                    let (id, before) = window
                        .update(cx, |this, _, _| {
                            (
                                this.selected_scope().unwrap().1,
                                this.permission.as_ref().unwrap().current_value.clone(),
                            )
                        })
                        .unwrap();
                    if store.committed_log(&workspace, &id).is_ok() {
                        return Err(io::Error::other("unexpected draft on startup"));
                    }
                    let (label, expected) = if before == "read-only" {
                        ("工作区内修改", "workspace-write")
                    } else {
                        ("仅可查看", "read-only")
                    };
                    click(window, cx, false, "").await?;
                    click(window, cx, false, label).await?;
                    wait_for_main_window(window, cx, "permission commit", |this, _| {
                        this.permission
                            .as_ref()
                            .is_some_and(|p| p.current_value == expected)
                    })
                    .await?;
                    click(window, cx, true, "").await?;
                    click(window, cx, true, "模型").await?;
                    click(window, cx, true, "Pro").await?;
                    wait_for_main_window(window, cx, "model commit", |this, _| {
                        this.current_model().model == "deepseek-v4-pro"
                    })
                    .await?;
                    let saved = store.history(&workspace, &id)?;
                    assert_eq!(saved.permission.current_value, expected);
                    assert_eq!(saved.model.unwrap().model, "deepseek-v4-pro");
                    if std::env::var_os("DSHR_DESKTOP_SCRIPT").is_some() {
                        assert!(crate::stock_turn::eligible(&home, Some("standard")));
                        window.update(cx, |this, _, cx| {
                            this.start_turn("Standard turn".into(), None, None, cx)
                        }).unwrap()?;
                        wait_for_main_window(window, cx, "standard turn", |this, _| {
                            this.active_input.is_none()
                        }).await?;
                        let turn = store.committed_log(&workspace,&id)?;
                        assert!(turn.events().iter().any(|event|event["type"]=="assistant/message"),"missing standard response");
                        assert!(!home.join("desktop-subagents.json").exists());
                        for (index, (name, line)) in [("goal", "/goal"), ("plan", "/plan off"), ("feedback", "/feedback Good"), ("compact", "/compact invalid")].into_iter().enumerate() {
                            wait_for_main_window(window, cx, "editable command menu", |this, _| {
                                ready(this) && this.react_input.projection.as_ref().is_some_and(|p| !p.locked)
                            }).await?;
                            window.update(cx, |this, _, cx| {
                                for agent in ["wrong-session", &id] {
                                    this.input_control(6000 + index as u64, "commands/execute",
                                        json!({"agentId":agent,"line":line,"submittedAttachments":[]}), cx);
                                }
                            }).unwrap();
                            let count = || store.committed_log(&workspace,&id).map(|log| log.events().iter()
                                .filter(|e| e["type"] == "command/run" && e["data"]["name"] == name).count());
                            wait_for_main_window(window, cx, name, |_, _| count().is_ok_and(|n| n > 0)).await?;
                            assert_eq!(count()?, 1);
                        }
                    }
                    if std::env::var_os("DSHR_DESKTOP_SCRIPT").is_some() {
                        let profile = home.join("official-desktop/profiles/desktop");
                        fs::create_dir_all(&profile)?;
                        fs::write(profile.join("cordis.patch.yml"), "- id: user-questions\n  disabled: true\n")?;
                        assert!(!crate::stock_turn::eligible(&home, Some("standard")));
                        window.update(cx, |this, _, cx| {
                            this.start_turn("Patched profile".into(), None, None, cx)
                        }).unwrap()?;
                        wait_for_main_window(window, cx, "patched profile turn", |this, _| {
                            this.active_input.is_none()
                        }).await?;
                        assert_eq!(store.committed_log(&workspace,&id)?.events().iter()
                            .filter(|event|event["type"]=="assistant/message").count(), 2);
                        assert!(!home.join("desktop-subagents.json").exists());
                    }
                    fs::write(&script, br#"[{"text":["Restored history."]}]"#)?;
                    run_interactive_turn(
                        InteractiveTurn {
                            data_dir: home.join("sessions"),
                            workspace: workspace.clone(),
                            dsh_home: home.clone(),
                            session_id: "history".into(),
                            prompt: "History".into(),
                            submitted_prompt: None,
                            model: None,
                            default_model: None,
                            default_permission: None,
                            input: None,
                            managed_provider_home: None,
                            desktop_image_runtime: None,
                            scripted_model: Some(script),
                            allowed_tools: Default::default(),
                        },
                        &Default::default(),
                        &mut |_| Ok(()),
                        None,
                    )?;
                    window
                        .update(cx, |this, _, cx| this.refresh_sessions(true, cx))
                        .unwrap();
                    wait_for_main_window(window, cx, "history controls", |this, _| {
                        ready(this)
                            && this.session.as_deref().ok() == Some("history")
                            && !this.messages.outline.entries().is_empty()
                    })
                    .await?;
                    check_feedback(window, cx, &store, &workspace).await?;
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(700))
                        .await;
                    window
                        .update(cx, |this, _, cx| {
                            if this.embedded_sidebar.read(cx).started() {
                                return Err(io::Error::other("Host requested during restore"));
                            }
                            assert!(this.react_input.error.is_none());
                            Ok(())
                        })
                        .unwrap()?;
                    assert!(!home.join("compat-runtime").exists());
                    Ok(())
                }
                .await;
                let _ = done.send(checked);
                cx.update(|app| app.quit()).unwrap();
            })
            .detach();
        });
    outcome.recv().map_err(io::Error::other)?
}

async fn check_feedback(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
    store: &InteractiveSessions,
    workspace: &std::path::Path,
) -> io::Result<()> {
    use crate::conversation::session_feedback::FeedbackOperation::*;
    let feedback = async |cx: &mut AsyncApp, op, args: serde_json::Value| {
        let (send, receive) = async_channel::bounded(1);
        window
            .update(cx, |this, _, cx| {
                this.request_hosted_feedback(
                    this.selected_scope().unwrap(),
                    op,
                    args,
                    move |result| {
                        let _ = send.try_send(result);
                    },
                    cx,
                );
            })
            .unwrap();
        let frame = receive.recv().await.unwrap();
        assert_eq!(frame["ok"], true, "{frame}");
        frame["value"].clone()
    };
    let log = store.committed_log(&workspace, "history")?;
    let message = log
        .events()
        .iter()
        .find(|e| e["type"] == "assistant/message")
        .unwrap()["data"]["message"]["id"]
        .clone();
    let mut args =
        json!({"sessionId":"history","messageId":message,"rating":"positive","ifVersion":null});
    for (note, code) in [
        ("  ".to_owned(), "note-blank"),
        ("长".repeat(2731), "note-too-large"),
    ] {
        let mut invalid = args.clone();
        invalid["note"] = json!(note);
        assert_eq!(feedback(cx, Put, invalid).await["error"]["code"], code);
    }
    let created = feedback(cx, Put, args.clone()).await;
    assert_eq!(created["ok"], true, "{created}");
    let stale = feedback(cx, Put, args.clone()).await;
    assert_eq!(stale["error"]["code"], "version-conflict");
    args["ifVersion"] = created["value"]["version"].clone();
    assert_eq!(feedback(cx, Put, args.clone()).await, created);
    args["rating"] = json!("negative");
    args["note"] = json!("需要补充验证。");
    let updated = feedback(cx, Put, args.clone()).await;
    assert_eq!(updated["value"]["createdAt"], created["value"]["createdAt"]);
    assert_ne!(updated["value"]["version"], created["value"]["version"]);
    assert_eq!(
        feedback(cx, List, json!({"sessionId":"history"})).await["value"]["items"],
        json!([updated["value"]])
    );
    args.as_object_mut().unwrap().remove("note");
    args["ifVersion"] = updated["value"]["version"].clone();
    args.as_object_mut().unwrap().remove("rating");
    for _ in 0..2 {
        assert_eq!(
            feedback(cx, Delete, args.clone()).await["value"]["absent"],
            true
        );
    }
    assert_eq!(
        feedback(cx, Record, json!({"sessionId":"history","text":"  Test  "})).await["value"]["recorded"],
        true
    );
    window
        .update(cx, |this, _, cx| {
            this.send_feedback_command("/feedback Useful", " Useful ", None, cx);
        })
        .unwrap();
    wait_for_main_window(window, cx, "feedback receipt", |this, _| {
        this.status
            .as_deref()
            .is_some_and(|s| s.starts_with("Feedback recorded for session history"))
    })
    .await?;
    let saved = store.committed_log(&workspace, "history")?;
    let appended: Vec<_> = saved.events()[log.events().len()..]
        .iter()
        .filter(|e| {
            e["type"]
                .as_str()
                .is_some_and(|t| t.starts_with("feedback/"))
        })
        .collect();
    assert_eq!(appended.len(), 5);
    assert_eq!(appended[4]["data"]["text"], "Useful");
    assert_eq!(appended[3]["data"]["text"], "Test");
    Ok(())
}
