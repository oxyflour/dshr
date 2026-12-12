use super::{Conversation, Node};
use crate::conversation::{
    code_highlights::CodeHighlights, react_host::hidden_window_size,
    react_tool_cards::wait_for_main_window,
};
use dshr_agent_core::{InteractiveSessions, InteractiveTurn, run_interactive_turn};
use gpui::{AppContext, AsyncApp, Bounds, WindowHandle, WindowOptions, point, px, size};
use serde_json::json;
use std::{fs, io, time::Instant};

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
                    let script = root.path().join("reply.json");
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
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(700))
                        .await;
                    window
                        .update(cx, |this, _, _| {
                            if this.desktop_host.is_some() || this.plugins.is_some() {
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
