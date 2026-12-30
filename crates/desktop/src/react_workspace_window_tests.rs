use std::{fs, io, path::Path};

use dshr_agent_core::{
    Cancellation, InteractiveSessions, InteractiveTurn, TurnOutcome, run_interactive_turn,
};
use gpui::{
    AnyWindowHandle, AppContext, AsyncApp, Bounds, KeyUpEvent, Keystroke, Pixels, Point,
    ScrollHandle, WindowHandle, WindowOptions, point, px, size,
};

use super::{Conversation, Node, ReactClient, SHORTCUT_REFERENCE_SEAT};
use crate::conversation::{
    TurnUpdate, code_highlights::CodeHighlights, react_host::hidden_window_size,
    react_tool_cards::wait_for_main_window,
};
use serde_json::{Value, json};

const COUNT: usize = 24;
const SCHEDULE: &str = "schedule.header";
const JOBS: &str = "jobs.list";
const SUBAGENTS: &str = "subagent.catalog";
const FIRST: &str = "schedule-owner";
const SECOND: &str = "schedule-neighbor";
const FIRST_TITLE: &str = "Active workspace session";
const SECOND_TITLE: &str = "Neighbor workspace session";
const TRAJECTORY_REPLY: &str = "Committed trajectory response";
const LONG_TASK: &str = "每日构建验证报告 Daily desktop compatibility and integration review for all scheduled workspace sessions";
const NEIGHBOR_TASK: &str = "Neighbor task";

fn seat<'a>(this: &'a Conversation, name: &str) -> Option<&'a Node> {
    this.react_workspace
        .tree
        .as_ref()?
        .find(|node| node.seat.as_deref() == Some(name))
}

fn popup<'a>(this: &'a Conversation, name: &str) -> Option<&'a Node> {
    seat(this, name)?.find(|node| node.portal && node.anchored_menu)
}

fn popup_scroll(this: &Conversation, name: &str) -> Option<ScrollHandle> {
    let renderer = &this.react_workspace.menu_scrolls;
    let mut scroll = None;
    popup(this, name)?.visit(&mut |node| {
        if scroll.is_none()
            && let Some(handle) = renderer
                .handle(node.id)
                .filter(|handle| handle.max_offset().height > px(0.))
        {
            scroll = Some(handle.clone());
        }
    });
    scroll
}

fn key(handle: AnyWindowHandle, cx: &mut AsyncApp, name: &str) {
    handle
        .update(cx, |_, window, app| {
            window.dispatch_keystroke(Keystroke::parse(name).unwrap(), app);
        })
        .expect("dispatch key to hidden window");
}

fn release(handle: WindowHandle<Conversation>, cx: &mut AsyncApp, name: &str) {
    handle
        .update(cx, |this, window, cx| {
            this.shortcut_key_up(
                &KeyUpEvent {
                    keystroke: Keystroke::parse(name).unwrap(),
                },
                window,
                cx,
            );
        })
        .expect("release key in hidden window");
}

fn click(handle: AnyWindowHandle, cx: &mut AsyncApp, position: Point<Pixels>) -> io::Result<()> {
    send_pointer(handle, cx, position, PointerInput::LeftDown)?;
    send_pointer(handle, cx, position, PointerInput::LeftUp)
}

enum PointerInput {
    Move,
    Drag,
    Wheel,
    LeftDown,
    LeftUp,
}

fn send_pointer(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    position: Point<Pixels>,
    input: PointerInput,
) -> io::Result<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        Foundation::{HWND, POINT},
        UI::WindowsAndMessaging::{
            PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        },
    };

    #[link(name = "user32")]
    unsafe extern "system" {
        fn ClientToScreen(window: HWND, position: *mut POINT) -> i32;
    }

    handle
        .update(cx, |_, window, _| {
            let raw = HasWindowHandle::window_handle(window)
                .map_err(|error| io::Error::other(format!("{error:?}")))?
                .as_raw();
            let RawWindowHandle::Win32(window_handle) = raw else {
                return Err(io::Error::other("pointer test needs a Win32 window"));
            };
            let hwnd = window_handle.hwnd.get() as HWND;
            let scale = window.scale_factor();
            let mut screen = POINT {
                x: (f32::from(position.x) * scale).round() as i32,
                y: (f32::from(position.y) * scale).round() as i32,
            };
            let (message, parameter) = match input {
                PointerInput::Move => (WM_MOUSEMOVE, 0),
                PointerInput::Drag => (WM_MOUSEMOVE, 1),
                PointerInput::LeftDown => (WM_LBUTTONDOWN, 1),
                PointerInput::LeftUp => (WM_LBUTTONUP, 0),
                PointerInput::Wheel => {
                    if unsafe { ClientToScreen(hwnd, &mut screen) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    (WM_MOUSEWHEEL, (u32::from((-360i16) as u16) << 16) as usize)
                }
            };
            let location = u32::from(screen.x as u16) | (u32::from(screen.y as u16) << 16);
            // Send only to the test window. The system pointer and foreground window stay in place.
            if unsafe { PostMessageW(hwnd, message, parameter, location as isize) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
        .map_err(io::Error::other)?
}

fn reply(this: &Conversation, action: &Value) {
    let params = if action.get("params").is_some_and(Value::is_object) {
        &action["params"]
    } else {
        action
    };
    if params["session"]
        .as_str()
        .is_some_and(|session| this.session.as_deref().ok() != Some(session))
    {
        return;
    }
    let task = |id: String, title: String, owner: &str| {
        json!({
            "id":id, "title":title, "status":"active", "kind":"after",
            "afterSeconds":60, "scheduledAt":"2099-01-01T00:00:00.000Z",
            "target":{"kind":"session","sessionId":owner}, "involvedSessionIds":[owner],
        })
    };
    let answer = match params["operation"].as_str() {
        Some("readScheduleCatalog") => {
            let mut tasks = vec![
                task("long-task".into(), LONG_TASK.into(), FIRST),
                task("neighbor-task".into(), NEIGHBOR_TASK.into(), SECOND),
            ];
            tasks.extend(
                (2..=COUNT).map(|i| task(format!("task-{i:02}"), format!("Task {i:02}"), FIRST)),
            );
            json!({"ok":true,"value":tasks})
        }
        Some("readSubagentCatalog") => json!(true),
        Some("jobCommand") if params["command"]["operation"] == "list" => json!({"job":{"frame":{
            "type":"rows", "jobs":(1..=COUNT).map(|i| json!({
                "id":format!("job-{i}"), "kind":"shell", "label":format!("Job {i:02}"),
                "status":"running", "startedAt":1000+i, "output":{"earliest":0,"total":0},
            })).collect::<Vec<_>>(),
        }}}),
        _ => return,
    };
    let request = action["request"].as_u64().unwrap();
    this.react_workspace.reply(request, answer);
}

fn record_trajectory(home: &Path, workspace: &Path) -> io::Result<()> {
    let script = home.join("trajectory-fixture.json");
    fs::write(
        &script,
        serde_json::to_vec(&json!([{ "text": [TRAJECTORY_REPLY] }]))?,
    )?;
    let outcome = run_interactive_turn(
        InteractiveTurn {
            data_dir: home.join("sessions"),
            workspace: workspace.to_owned(),
            dsh_home: home.to_owned(),
            session_id: FIRST.into(),
            prompt: "Committed trajectory prompt".into(),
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
        &Cancellation::default(),
        &mut |_| Ok(()),
        None,
    )?;
    assert_eq!(outcome, TurnOutcome::Completed);
    Ok(())
}

#[test]
#[ignore = "requires the locked Windows DSH installation and a hidden GPUI window"]
fn installed_main_window_keeps_header_menu_focus_visible() -> io::Result<()> {
    crate::compatibility_host::desktop_installation()?;
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&home)?;
    record_trajectory(&home, &workspace)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    let shortcut_file = home.join("keybindings.json");
    let saved = serde_json::to_vec(&json!({"schemaVersion":2, "profiles":{"desktop:windows":{
        "sidebar.left.toggle":{"code":"KeyJ", "secondCode":"KeyL", "modifiers":["control"]},
    }}}))?;
    fs::write(&shortcut_file, &saved)?;
    let mut titles = Vec::new();
    for (session, title) in [(FIRST, FIRST_TITLE), (SECOND, SECOND_TITLE)] {
        store.save_draft(&workspace, session)?;
        titles.push((session, store.rename(&workspace, session, title, 180)?));
    }
    let sessions = store.list()?;
    let (worker, frames) = ReactClient::Workspace.open::<Value>()?;
    let (done, outcome) = std::sync::mpsc::channel();
    gpui::Application::new().with_assets(rok_ui::prelude::Assets).run(move |app| {
        rok_ui::init(app);
        CodeHighlights::install(app);
        let bounds = Bounds::new(point(px(24.), px(24.)), size(px(980.), px(640.)));
        let window = app.open_window(WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            show: false, focus: false, ..Default::default()
        }, |window, app| app.new(|cx| {
            let mut view = Conversation::with_location(Ok(home), Ok(workspace), cx);
            view.main_window = Some(window.window_handle());
            view.session = Ok(FIRST.to_owned());
            view.agent_preset_locked = true;
            view.sessions = sessions;
            for (session, title) in titles {
                view.record_title(session, Some(title));
            }
            view.react_workspace.client.worker = Some(worker);
            view.apply(TurnUpdate::Activity(json!({
                "type":"assistant/message","seq":1,"data":{"turn":1,"step":1,"message":{
                    "content":[{"type":"text","text":"Header menu fixture"}],
                }},
            })), cx);
            for i in 1..=COUNT {
                view.apply(TurnUpdate::Activity(json!({
                    "type":"subagent/catalog","data":{"version":1,"mode":"one-shot",
                        "childId":format!("child-{i}"),"childCreatedAt":i,"label":format!("Child {i:02}")},
                })), cx);
            }
            view
        })).expect("open a hidden GPUI main window");
        let resize = window.update(app, |_, window, _| hidden_window_size(window, bounds.size)).unwrap();
        app.spawn(async move |cx| {
            while let Ok(Ok(frame)) = frames.recv().await {
                let dispatched = window.update(cx, |this, _, cx| {
                    if frame["serial"] != this.react_workspace.client.serial { return; }
                    if frame["kind"] == "invoke"
                        && frame["service"] == "workspace"
                        && frame["method"] == "action"
                        && !matches!(
                            frame["params"]["operation"].as_str(),
                            Some("openSession" | "selectTranscriptView")
                        )
                    {
                        reply(this, &frame);
                    } else {
                        this.apply_workspace_frame(serde_json::from_value(frame).unwrap(), cx);
                    }
                });
                if dispatched.is_err() { break; }
            }
        }).detach();

        app.spawn(async move |cx| {
            let checked = async {
                resize()?;
                exercise_menus(window, cx).await?;
                exercise_composer_inset(window, cx).await?;
                exercise_hover(window, cx).await?;
                exercise_sidebar_button_hover(window, cx).await?;
                exercise_shortcut_reference(window, cx).await?;
                exercise_existing_shortcuts(window, cx).await?;
                exercise_trajectory_exit(window, cx).await?;
                open_loaded_trajectory(window, cx).await?;
                exercise_selection_focus(window, cx).await?;
                wait_for_main_window(window, cx, "the trajectory closing when switching sessions", |this, _| {
                    this.rendered_trajectory_search().is_none()
                }).await?;
                exercise_sidebar_resize_scroll(window, cx).await?;
                assert_eq!(fs::read(shortcut_file)?, saved);
                Ok(())
            }.await;
            let _ = done.send(checked);
            cx.update(|app| app.quit()).unwrap();
        }).detach();
    });
    outcome.recv().map_err(io::Error::other)?
}

async fn exercise_composer_inset(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    wait_for_main_window(
        window,
        cx,
        "populated conversation input card and statistics",
        |this, _| {
            !this.is_blank_conversation()
                && this.react_composer.card_bounds.bounds().size.height > px(0.)
                && this.react_composer.statistics_bounds.bounds().top() > px(0.)
        },
    )
    .await?;
    window
        .update(cx, |this, window, _| {
            let card = this.react_composer.card_bounds.bounds();
            let stats = this.react_composer.statistics_bounds.bounds();
            let bottom = window.viewport_size().height;
            let tolerance = 1. / window.scale_factor();
            eprintln!(
                "composer inset {:?}, statistics {:?}, bottom {:?}",
                bottom - card.bottom(),
                stats,
                bottom
            );
            if (f32::from(bottom - stats.bottom()) - 4.).abs() > tolerance
                || (f32::from(stats.top() - card.bottom()) - 4.).abs() > tolerance
                || f32::from(stats.size.height) < 22. - tolerance
            {
                return Err(io::Error::other(
                    "input card does not match DSH dock spacing",
                ));
            }
            Ok(())
        })
        .map_err(io::Error::other)?
}

async fn exercise_sidebar_resize_scroll(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let handle = window.into();
    window
        .update(cx, |this, _, cx| {
            this.reveal_left_sidebar(cx);
            assert_eq!(this.left_sidebar_width(), 280.);
        })
        .unwrap();
    wait_for_main_window(window, cx, "workspace list viewport", |this, _| {
        this.react_workspace.scroller.bounds().size.width > px(0.)
    })
    .await?;
    let scroll = window
        .update(cx, |this, _, _| this.react_workspace.scroller.clone())
        .unwrap();
    let before = scroll.bounds().size.width;
    let at = |x| point(px(x), px(220.));
    send_pointer(handle, cx, at(277.), PointerInput::Move)?;
    send_pointer(handle, cx, at(277.), PointerInput::LeftDown)?;
    wait_for_main_window(window, cx, "sidebar grip", |this, _| {
        this.react_workspace.left_sidebar.drag_offset.is_some()
    })
    .await?;
    for (x, width) in [(480., 420.), (170., 264.), (337., 340.)] {
        send_pointer(handle, cx, at(x), PointerInput::Drag)?;
        wait_for_main_window(window, cx, "dragged sidebar and list width", |this, _| {
            (this.left_sidebar_width() - width).abs() < 1.
                && (f32::from(scroll.bounds().size.width - before) - (width - 280.)).abs() < 2.
        })
        .await?;
    }
    send_pointer(handle, cx, at(337.), PointerInput::LeftUp)?;
    wait_for_main_window(window, cx, "release sidebar", |this, _| {
        this.react_workspace.left_sidebar.drag_offset.is_none()
    })
    .await?;
    window
        .update(cx, |this, _, cx| {
            for i in 0..32 {
                this.workspace_folders.remember(
                    &this
                        .workspace
                        .as_ref()
                        .unwrap()
                        .join(format!("overflow-{i:02}")),
                );
            }
            cx.notify();
        })
        .unwrap();
    wait_for_main_window(window, cx, "overflow workspace rows", |this, _| {
        seat(this, "sidebar.workspaces")
            .and_then(|node| {
                node.find(|item| {
                    item.text
                        .as_deref()
                        .is_some_and(|text| text.contains("overflow-31"))
                })
            })
            .is_some()
    })
    .await?;
    let (last, fixed) = window
        .update(cx, |this, _, cx| {
            let row = seat(this, "sidebar.workspaces")
                .unwrap()
                .find(|node| {
                    node.row_drag.is_some()
                        && node
                            .find(|item| item.text.as_deref() == Some("overflow-31"))
                            .is_some()
                })
                .unwrap();
            let last = this.react_workspace.rows[&row.id].clone();
            let fixed = ["sidebar.navigation", "sidebar.settings"].map(|name| {
                let id = seat(this, name).unwrap().find(Node::focusable).unwrap().id;
                this.react_workspace
                    .layout_probes
                    .entry(id)
                    .or_default()
                    .clone()
            });
            cx.notify();
            (last, fixed)
        })
        .unwrap();
    wait_for_main_window(window, cx, "fixed navigation and footer", |_, _| {
        fixed.iter().all(|probe| probe.get().is_some())
    })
    .await?;
    let fixed_before = fixed.each_ref().map(|probe| probe.get());
    eprintln!(
        "workspace scroll {:?} max {:?} last {:?}",
        scroll.bounds(),
        scroll.max_offset(),
        last.get()
    );
    if scroll.max_offset().height <= px(100.) {
        return Err(io::Error::other(
            "workspace list has no usable scroll range",
        ));
    }
    let bounds = scroll.bounds();
    send_pointer(handle, cx, bounds.center(), PointerInput::Move)?;
    send_pointer(handle, cx, bounds.center(), PointerInput::Wheel)?;
    wait_for_main_window(window, cx, "scrolling workspaces", |_, _| {
        scroll.offset().y < px(0.)
    })
    .await?;
    for _ in 0..24 {
        send_pointer(handle, cx, bounds.center(), PointerInput::Wheel)?;
    }
    let sessions = |this: &Conversation| {
        [FIRST, SECOND].map(|id| {
            session_row(this, this.display_title(id))
                .and_then(|node| this.react_workspace.rows.get(&node.id))?
                .get()
        })
    };
    wait_for_main_window(
        window,
        cx,
        "last workspace and sessions visible",
        |this, _| {
            let visible = |row: Bounds<Pixels>| {
                row.top() >= bounds.top() && row.bottom() <= bounds.bottom() + px(1.)
            };
            last.get().is_some_and(visible)
                && sessions(this)
                    .into_iter()
                    .all(|row| row.is_some_and(visible))
        },
    )
    .await
    .map_err(|error| {
        let rows = window.update(cx, |this, _, _| sessions(this)).unwrap();
        io::Error::other(format!(
            "{error}. Session rows {rows:?}, last {:?}, offset {:?}",
            last.get(),
            scroll.offset()
        ))
    })?;
    eprintln!(
        "workspace offset {:?} last {:?}",
        scroll.offset(),
        last.get()
    );
    assert_eq!(scroll.bounds(), bounds);
    assert_eq!(fixed.each_ref().map(|probe| probe.get()), fixed_before);
    Ok(())
}

async fn header_tab_bounds(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
    index: usize,
    description: &str,
) -> io::Result<crate::conversation::react_host::PopupAnchor> {
    let tab = wait_for_main_window(window, cx, description, |this, _| {
        let Some(header) = seat(this, "conversation.session.header") else {
            return false;
        };
        let mut count = 0;
        let mut found = false;
        header.visit(&mut |node| {
            if node.dom_role.as_deref() == Some("tab") && node.handles("click") {
                if count == index {
                    found = true;
                }
                count += 1;
            }
        });
        found
    })
    .await?;
    let _ = tab;
    let probe = window
        .update(cx, |this, _, cx| {
            let header = seat(this, "conversation.session.header").unwrap();
            let mut tabs = Vec::new();
            header.visit(&mut |node| {
                if node.dom_role.as_deref() == Some("tab") && node.handles("click") {
                    tabs.push(node.id);
                }
            });
            let id = tabs[index];
            let probe = this
                .react_workspace
                .layout_probes
                .entry(id)
                .or_default()
                .clone();
            cx.notify();
            probe
        })
        .unwrap();
    wait_for_main_window(window, cx, description, |_, _| probe.get().is_some()).await?;
    Ok(probe)
}

async fn open_loaded_trajectory(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let button =
        header_tab_bounds(window, cx, 1, "the trajectory button in the session header").await?;
    click(window.into(), cx, button.get().unwrap().center())?;
    wait_for_main_window(
        window,
        cx,
        "the original trajectory showing committed records and its search field",
        |this, _| {
            this.rendered_trajectory_search().is_some()
                && this.rendered_trajectory_record(TRAJECTORY_REPLY)
        },
    )
    .await
}

async fn exercise_trajectory_exit(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    open_loaded_trajectory(window, cx).await?;
    let schedule = window
        .update(cx, |this, _, _| {
            let trigger = seat(this, SCHEDULE).unwrap().find(Node::focusable).unwrap();
            let name = trigger.style.anchor_name.as_ref().unwrap();
            this.react_workspace.anchors[name].clone()
        })
        .unwrap();
    wait_for_main_window(
        window,
        cx,
        "the schedule button beside the loaded trajectory",
        |_, _| schedule.get().is_some(),
    )
    .await?;
    click(handle, cx, schedule.get().unwrap().center())?;
    wait_for_main_window(
        window,
        cx,
        "mouse opening the schedule menu while the trajectory remains loaded",
        |this, _| {
            popup(this, SCHEDULE).is_some() && this.rendered_trajectory_record(TRAJECTORY_REPLY)
        },
    )
    .await?;
    key(handle, cx, "escape");
    release(window, cx, "escape");
    wait_for_main_window(
        window,
        cx,
        "Escape closing the schedule menu before the trajectory",
        |this, _| {
            popup(this, SCHEDULE).is_none() && this.rendered_trajectory_record(TRAJECTORY_REPLY)
        },
    )
    .await?;
    let composer = window
        .update(cx, |this, window, cx| {
            let search = this
                .rendered_trajectory_search()
                .unwrap()
                .read(cx)
                .focus_handle_ref();
            window.focus(search);
            this.composer.read(cx).focus_handle_ref().clone()
        })
        .unwrap();
    key(handle, cx, "escape");
    release(window, cx, "escape");
    wait_for_main_window(
        window,
        cx,
        "Escape returning to the composer from trajectory search",
        |this, window| {
            this.selected_scope()
                .is_some_and(|scope| !this.trajectory_is_open(&scope))
                && composer.is_focused(window)
        },
    )
    .await?;

    open_loaded_trajectory(window, cx).await?;
    // A conversation can become temporarily unavailable while the trajectory remains open.
    window
        .update(cx, |this, _, cx| {
            this.loading = true;
            assert!(!this.can_open_session_plugins());
            cx.notify();
        })
        .unwrap();
    let button = header_tab_bounds(
        window,
        cx,
        0,
        "the return button during conversation loading",
    )
    .await?;
    click(handle, cx, button.get().unwrap().center())?;
    wait_for_main_window(
        window,
        cx,
        "mouse closing the reopened trajectory while loading",
        |this, _| {
            this.selected_scope()
                .is_some_and(|scope| !this.trajectory_is_open(&scope))
        },
    )
    .await?;
    window
        .update(cx, |this, _, cx| {
            this.loading = false;
            cx.notify();
        })
        .unwrap();
    Ok(())
}

fn session_row<'a>(this: &'a Conversation, title: &str) -> Option<&'a Node> {
    seat(this, "sidebar.workspaces")?.find(|node| {
        node.dom_role.as_deref() == Some("treeitem")
            && node
                .find(|text| text.text.as_deref() == Some(title))
                .is_some()
    })
}

async fn exercise_selection_focus(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    wait_for_main_window(
        window,
        cx,
        "the sidebar accepting session selection",
        |this, _| {
            this.react_workspace.snapshot["canNavigate"] == true
                && hover_anchor(this, SECOND_TITLE).is_some()
        },
    )
    .await?;
    key(handle, cx, "tab");
    release(window, cx, "tab");
    let (bounds, hovered) = window
        .update(cx, |this, window, cx| {
            let selected = session_row(this, FIRST_TITLE).unwrap();
            assert!(selected.selected && !selected.shows_keyboard_ring(cx));
            let neighbor = session_row(this, SECOND_TITLE).unwrap();
            assert!(!neighbor.selected && neighbor.shows_keyboard_ring(cx));
            let id = neighbor.id;
            window.focus(&this.react_workspace.focus[&id]);
            let hovered = this
                .react_workspace
                .hover_probes
                .entry(id)
                .or_default()
                .clone();
            cx.notify();
            (this.react_workspace.rows[&id].clone(), hovered)
        })
        .unwrap();
    send_pointer(
        handle,
        cx,
        bounds.get().unwrap().center(),
        PointerInput::Move,
    )?;
    wait_for_main_window(
        window,
        cx,
        "mouse hovering the adjacent session row",
        |_, _| hovered.get(),
    )
    .await
    .map_err(|error| io::Error::other(format!("{error}. Row: {:?}", bounds.get())))?;
    click(handle, cx, bounds.get().unwrap().center())?;
    wait_for_main_window(
        window,
        cx,
        "selecting the adjacent session by mouse",
        |this, _| {
            this.session.as_deref().ok() == Some(SECOND)
                && session_row(this, this.display_title(SECOND)).is_some_and(|node| node.selected)
        },
    )
    .await
    .map_err(|error| {
        let detail = window
            .update(cx, |this, _, _| {
                let mut rows = Vec::new();
                if let Some(sidebar) = seat(this, "sidebar.workspaces") {
                    sidebar.visit(&mut |node| {
                        if node.dom_role.as_deref() == Some("treeitem") {
                            rows.push((node.label.clone(), node.selected));
                        }
                    });
                }
                format!(
                    "session={:?}, loading={}, status={:?}, selected={}, rows={rows:?}",
                    this.session,
                    this.loading,
                    this.status,
                    this.react_workspace.snapshot["selected"]
                )
            })
            .unwrap_or_default();
        io::Error::other(format!("{error}. {detail}"))
    })?;
    window
        .update(cx, |this, _, cx| {
            let selected = session_row(this, this.display_title(SECOND)).unwrap();
            assert!(!selected.shows_keyboard_ring(cx));
            assert!(
                !session_row(this, FIRST_TITLE)
                    .unwrap()
                    .shows_keyboard_ring(cx)
            );
        })
        .unwrap();
    Ok(())
}

async fn exercise_sidebar_button_hover(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    let targets = window
        .update(cx, |this, _, cx| {
            let mut buttons = Vec::new();
            seat(this, "sidebar.navigation").unwrap().visit(&mut |node| {
                if node.focusable()
                    && matches!(
                        node.label.as_deref(),
                        Some(
                            "收起侧边栏"
                                | "新建会话"
                                | "插件"
                                | "自动化任务"
                                | "更多"
                                | "搜索会话"
                                | "视图选项"
                                | "添加工作区"
                        )
                    )
                {
                    buttons.push((node.id, node.label.clone().unwrap()));
                }
            });
            assert_eq!(buttons.len(), 9);
            let nav = seat(this, "sidebar.navigation").unwrap();
            let resolved = buttons
                .into_iter()
                .map(|(id, label)| {
                    let node = nav.find(|node| node.id == id).unwrap();
                    let hover_owner = if node.style.hover_color.is_some() {
                        Some(node.id)
                    } else {
                        nav.find(|parent| parent.children.iter().any(|child| child.id == id))
                            .filter(|parent| parent.style.hover_color.is_some())
                            .map(|parent| parent.id)
                    };
                    let is_brand_logo = label == "新建会话"
                        && node.find(|child| child.text.is_some()).is_none()
                        && node.style.height.is_none();
                    assert_eq!(
                        hover_owner.is_none(),
                        is_brand_logo,
                        "unexpected hover owner for sidebar button {label:?} (id={id}): {hover_owner:?}"
                    );
                    (id, label, hover_owner)
                })
                .collect::<Vec<_>>();
            assert_eq!(
                resolved.iter().filter(|(_, _, owner)| owner.is_some()).count(),
                8
            );
            let client = &mut this.react_workspace;
            client.layout_probes.clear();
            client.hover_probes.clear();
            let targets = resolved
                .into_iter()
                .map(|(id, label, hover_owner)| {
                    (
                        label,
                        client.layout_probes.entry(id).or_default().clone(),
                        hover_owner.map(|owner| client.hover_probes.entry(owner).or_default().clone()),
                    )
                })
                .collect::<Vec<_>>();
            cx.notify();
            targets
        })
        .unwrap();
    wait_for_main_window(window, cx, "the sidebar toolbar button layout", |_, _| {
        targets.iter().all(|(_, bounds, _)| bounds.get().is_some())
    })
    .await?;
    for (label, bounds, _) in &targets {
        let rect = bounds.get().unwrap();
        if matches!(label.as_str(), "插件" | "自动化任务" | "更多")
            || (label == "新建会话" && rect.size.height >= px(34.))
        {
            assert!(
                rect.size.width >= px(200.),
                "expanded sidebar button {label:?} collapsed to {:?}",
                rect.size
            );
        }
    }
    let viewport = window
        .update(cx, |_, window, _| window.viewport_size())
        .unwrap();
    for (label, bounds, hovered) in &targets {
        let Some(hovered) = hovered else {
            continue;
        };
        send_pointer(
            handle,
            cx,
            bounds.get().unwrap().center(),
            PointerInput::Move,
        )?;
        wait_for_main_window(
            window,
            cx,
            &format!("{label} gaining native hover"),
            |_, _| hovered.get(),
        )
        .await?;
        send_pointer(
            handle,
            cx,
            point(viewport.width - px(20.), viewport.height - px(20.)),
            PointerInput::Move,
        )?;
        wait_for_main_window(
            window,
            cx,
            &format!("{label} releasing native hover"),
            |_, _| !hovered.get(),
        )
        .await?;
    }
    window
        .update(cx, |this, _, _| this.react_workspace.hover_probes.clear())
        .unwrap();
    Ok(())
}

async fn exercise_existing_shortcuts(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    window
        .update(cx, |this, _, cx| this.reveal_left_sidebar(cx))
        .unwrap();
    wait_for_main_window(
        window,
        cx,
        "the settings button in the sidebar footer",
        |this, _| {
            seat(this, "sidebar.settings")
                .and_then(|row| row.find(Node::focusable))
                .is_some()
        },
    )
    .await?;
    let (row, glyph) = window
        .update(cx, |this, _, cx| {
            assert!(seat(this, "sidebar.shortcuts").is_none());
            let button = seat(this, "sidebar.settings")
                .unwrap()
                .find(Node::focusable)
                .unwrap();
            let glyph = button
                .find(Node::has_svg)
                .expect("the settings icon inside the trigger");
            let (button, glyph) = (button.id, glyph.id);
            let probes = &mut this.react_workspace.layout_probes;
            probes.clear();
            let bounds = (
                probes.entry(button).or_default().clone(),
                probes.entry(glyph).or_default().clone(),
            );
            cx.notify();
            bounds
        })
        .unwrap();
    wait_for_main_window(
        window,
        cx,
        "the native settings row and icon bounds",
        |_, _| row.get().is_some() && glyph.get().is_some(),
    )
    .await?;
    let (row, glyph) = (row.get().unwrap(), glyph.get().unwrap());
    let (scale, viewport) = window
        .update(cx, |_, window, _| {
            (window.scale_factor(), window.viewport_size())
        })
        .unwrap();
    let near = |value, expected| f32::from(value - expected).abs() <= 1. / scale;
    assert!(near(row.size.height, px(42.)), "{row:?}");
    assert!(row.size.width >= px(240.), "{row:?}");
    assert_eq!(glyph.size, size(px(16.), px(16.)));
    assert!(
        near(row.left(), px(11.)) && near(row.bottom(), viewport.height - px(6.)),
        "{row:?}"
    );
    assert!(
        near(glyph.left(), row.left() + px(9.)) && near(glyph.center().y, row.center().y),
        "{glyph:?} in {row:?}"
    );
    window
        .update(cx, |this, _, _| this.react_workspace.shortcut_keys.clear())
        .unwrap();
    key(handle, cx, "ctrl-b");
    release(window, cx, "ctrl-b");
    window
        .update(cx, |this, _, _| {
            assert!(!this.react_workspace.left_sidebar.collapsed())
        })
        .unwrap();
    key(handle, cx, "ctrl-j");
    key(handle, cx, "ctrl-l");
    release(window, cx, "ctrl-l");
    release(window, cx, "ctrl-j");
    wait_for_main_window(
        window,
        cx,
        "the replacement chord toggling the sidebar",
        |this, _| this.react_workspace.left_sidebar.collapsed(),
    )
    .await?;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN, WM_KEYUP};
    let hwnd = window.update(cx, |this, window, cx| -> io::Result<_> {
        assert!(this.react_workspace.shortcut_keyboard_attached);
        let serial = this.react_workspace.client.serial;
        this.apply_workspace_frame(serde_json::from_value(json!({"kind":"invoke", "serial":serial,
            "service":"workspace", "method":"shortcutBindings",
            "params":{"bindings":[{"id":"sidebar.left.toggle", "code":"KeyJ", "modifiers":[], "blocked":false}]}}))?, cx);
        let raw = HasWindowHandle::window_handle(window)
            .map_err(|error| io::Error::other(format!("{error:?}")))?.as_raw();
        let RawWindowHandle::Win32(raw) = raw else { return Err(io::Error::other("not a Win32 window")); };
        Ok(raw.hwnd.get())
    }).unwrap()?;
    // A layout can report a different logical key for this physical position.
    let scan = (0x24 << 16) | 1;
    if unsafe { PostMessageW(hwnd as _, WM_KEYDOWN, b'Y'.into(), scan) } == 0
        || unsafe { PostMessageW(hwnd as _, WM_KEYUP, b'Y'.into(), scan | (3 << 30)) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    wait_for_main_window(
        window,
        cx,
        "the physical scan code reaching the hidden main window",
        |this, _| !this.react_workspace.left_sidebar.collapsed(),
    )
    .await?;
    Ok(())
}

async fn exercise_shortcut_reference(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    let (composer, search) = window
        .update(cx, |this, window, cx| {
            let composer = this.composer.read(cx).focus_handle_ref().clone();
            let search = this
                .react_workspace
                .shortcut_input
                .state
                .read(cx)
                .focus_handle_ref()
                .clone();
            window.focus(&composer);
            (composer, search)
        })
        .unwrap();
    key(handle, cx, "ctrl-/");
    wait_for_main_window(window, cx, "Ctrl+/ opening the shortcut reference and focusing its search", |this, window| {
        search.is_focused(window) && this.react_workspace.portal_dialog(SHORTCUT_REFERENCE_SEAT)
            .is_some_and(|dialog| dialog.label.as_deref() == Some("快捷键"))
    }).await.map_err(|error| {
        let detail = window.update(cx, |this, window, cx| {
            let client = &this.react_workspace;
            let dialog = client.portal_dialog(SHORTCUT_REFERENCE_SEAT).and_then(|node| node.label.clone());
            format!("dialog={dialog:?}, input={:?}, search_focused={}, composer_focused={}, origin_recorded={}, has_focus={}",
                client.shortcut_input.id, search.is_focused(window), composer.is_focused(window),
                client.shortcut_origin.is_some(), window.focused(cx).is_some())
        }).unwrap_or_default();
        io::Error::other(format!("{error}. {detail}"))
    })?;

    window
        .update(cx, |this, _, cx| {
            this.react_workspace
                .shortcut_input
                .state
                .update(cx, |input, cx| input.set_text("rename", cx));
        })
        .unwrap();
    wait_for_main_window(
        window,
        cx,
        "the original shortcut search filtering the reference",
        |this, _| {
            this.react_workspace
                .portal_dialog(SHORTCUT_REFERENCE_SEAT)
                .is_some_and(|dialog| {
                    dialog
                        .find(|node| node.text.as_deref() == Some("重命名会话"))
                        .is_some()
                        && dialog
                            .find(|node| node.text.as_deref() == Some("搜索会话"))
                            .is_none()
                })
        },
    )
    .await?;
    key(handle, cx, "escape");
    wait_for_main_window(
        window,
        cx,
        "Escape closing the shortcut reference and restoring composer focus",
        |this, window| {
            composer.is_focused(window)
                && this
                    .react_workspace
                    .portal_dialog(SHORTCUT_REFERENCE_SEAT)
                    .is_none()
        },
    )
    .await?;
    Ok(())
}

async fn exercise_menus(window: WindowHandle<Conversation>, cx: &mut AsyncApp) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    wait_for_main_window(window, cx, "all three original menu triggers", |this, _| {
        [SCHEDULE, JOBS, SUBAGENTS].into_iter().all(|name| {
            seat(this, name)
                .and_then(|root| root.find(Node::focusable))
                .is_some()
        })
    })
    .await?;

    for (name, open, max_height) in [
        (SCHEDULE, "enter", 420.),
        (JOBS, "down", 480.),
        (SUBAGENTS, "down", 560.),
    ] {
        let trigger = window
            .update(cx, |this, window, _| {
                let node = seat(this, name).unwrap().find(Node::focusable).unwrap();
                let focus = this.react_workspace.focus[&node.id].clone();
                window.focus(&focus);
                focus
            })
            .unwrap();
        key(handle, cx, open);
        wait_for_main_window(window, cx, name, |this, _| {
            popup_scroll(this, name).is_some()
        })
        .await?;

        let scroll = window
            .update(cx, |this, window, _| {
                let scroll = popup_scroll(this, name).unwrap();
                let portal = popup(this, name).unwrap();
                let anchor = this.react_workspace.anchors
                    [portal.style.position_anchor.as_ref().unwrap()]
                .get()
                .unwrap();
                let bounds = this
                    .react_workspace
                    .menu_scrolls
                    .handle(portal.id)
                    .unwrap()
                    .bounds();
                let viewport = window.viewport_size();
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= viewport.width,
                    "{name}: {bounds:?}, trigger {anchor:?}, viewport {viewport:?}"
                );
                assert!(
                    bounds.top() >= anchor.bottom() && bounds.bottom() <= viewport.height,
                    "{name}: {bounds:?}, trigger {anchor:?}, viewport {viewport:?}"
                );
                assert!(
                    bounds.size.height <= px(max_height + 1.).min(viewport.height - px(139.)),
                    "{name} menu {bounds:?} exceeds {max_height} in {viewport:?}"
                );
                scroll
            })
            .unwrap();

        if name == SUBAGENTS {
            key(handle, cx, "home");
            wait_for_main_window(
                window,
                cx,
                "Home reaching the first subagent",
                |this, window| {
                    popup(this, name).is_some_and(|menu| {
                        menu.find(|node| {
                            node.id != menu.id
                                && this
                                    .react_workspace
                                    .focus
                                    .get(&node.id)
                                    .is_some_and(|focus| focus.is_focused(window))
                        })
                        .is_some()
                    })
                },
            )
            .await?;
            key(handle, cx, "end");
            wait_for_main_window(
                window,
                cx,
                "End moving focus to a visible subagent",
                |this, window| {
                    popup(this, name)
                        .and_then(|menu| {
                            menu.find(|node| {
                                this.react_workspace
                                    .focus
                                    .get(&node.id)
                                    .is_some_and(|focus| focus.is_focused(window))
                            })
                        })
                        .and_then(|node| this.react_workspace.menu_scrolls.target(node.id))
                        .is_some_and(|(scroller, row)| {
                            scroller.offset().y < px(0.)
                                && row.get().is_some_and(|bounds| {
                                    bounds.top() >= scroller.bounds().top() - px(1.)
                                        && bounds.bottom() <= scroller.bounds().bottom() + px(1.)
                                })
                        })
                },
            )
            .await?;
            let at_end = scroll.offset().y;
            key(handle, cx, "home");
            wait_for_main_window(
                window,
                cx,
                "Home returning the subagent list to the top",
                |_, _| scroll.offset().y > at_end,
            )
            .await?;
        }

        let previous = scroll.offset().y;
        send_pointer(handle, cx, scroll.bounds().center(), PointerInput::Wheel)?;
        wait_for_main_window(window, cx, "wheel scrolling the original menu", |_, _| {
            scroll.offset().y < previous
        })
        .await?;
        key(handle, cx, "escape");
        wait_for_main_window(
            window,
            cx,
            "Escape closing the menu and restoring its trigger",
            |this, window| popup(this, name).is_none() && trigger.is_focused(window),
        )
        .await?;
    }
    Ok(())
}

fn hover_anchor(this: &Conversation, title: &str) -> Option<Bounds<Pixels>> {
    let workspace = &this.react_workspace;
    let node = workspace.tree.as_ref()?.find(|node| {
        node.style
            .anchor_name
            .as_deref()
            .is_some_and(|name| name.starts_with("hover-card:"))
            && node
                .find(|node| node.text.as_deref() == Some(title))
                .is_some()
    })?;
    workspace
        .anchors
        .get(node.style.anchor_name.as_ref()?)?
        .get()
}

fn hover_popup<'a>(this: &'a Conversation, title: &str) -> Option<&'a Node> {
    this.react_workspace.tree.as_ref()?.find(|node| {
        node.portal
            && node.style.position_right
            && node
                .find(|node| node.text.as_deref() == Some(title))
                .is_some()
    })
}

async fn measure_hover(
    window: WindowHandle<Conversation>,
    cx: &mut AsyncApp,
    title: &str,
) -> io::Result<(Bounds<Pixels>, Bounds<Pixels>)> {
    let (popup, text) = window
        .update(cx, |this, _, cx| {
            let panel = hover_popup(this, title).expect("task hover visible");
            let text = panel
                .find(|node| node.projects_text(title))
                .expect("rendered task title")
                .id;
            let popup = panel.id;
            let probes = &mut this.react_workspace.layout_probes;
            probes.clear();
            let popup = probes.entry(popup).or_default().clone();
            let text = probes.entry(text).or_default().clone();
            cx.notify();
            (popup, text)
        })
        .unwrap();
    wait_for_main_window(window, cx, "layout of task hover panel and text", |_, _| {
        popup.get().is_some_and(|bounds| bounds.size.width > px(0.))
            && text.get().is_some_and(|bounds| bounds.size.height > px(0.))
    })
    .await
    .map_err(|error| {
        io::Error::other(format!(
            "{error}. Panel {:?}, title {:?}",
            popup.get(),
            text.get()
        ))
    })?;
    Ok((popup.get().unwrap(), text.get().unwrap()))
}

async fn exercise_hover(window: WindowHandle<Conversation>, cx: &mut AsyncApp) -> io::Result<()> {
    let handle: AnyWindowHandle = window.into();
    window
        .update(cx, |this, _, cx| this.reveal_left_sidebar(cx))
        .unwrap();
    wait_for_main_window(
        window,
        cx,
        "the two session-row hover anchors",
        |this, _| {
            hover_anchor(this, FIRST_TITLE).is_some() && hover_anchor(this, SECOND_TITLE).is_some()
        },
    )
    .await?;
    let (first_row, second_row, viewport) = window
        .update(cx, |this, window, _| {
            (
                hover_anchor(this, FIRST_TITLE).unwrap(),
                hover_anchor(this, SECOND_TITLE).unwrap(),
                window.viewport_size(),
            )
        })
        .unwrap();
    send_pointer(handle, cx, first_row.center(), PointerInput::Move)?;
    wait_for_main_window(
        window,
        cx,
        "only the first session's task hover",
        |this, _| {
            hover_popup(this, LONG_TASK).is_some() && hover_popup(this, NEIGHBOR_TASK).is_none()
        },
    )
    .await?;
    let actions = window
        .update(cx, |this, _, cx| {
            let row = session_row(this, FIRST_TITLE).unwrap();
            let buttons = [
                format!("会话“{FIRST_TITLE}”的操作"),
                "归档会话".into(),
                "置顶会话".into(),
            ];
            let ids = buttons.map(|label| {
                row.find(|node| node.label.as_ref() == Some(&label))
                    .expect(&label)
                    .id
            });
            let probes = ids.map(|id| {
                this.react_workspace
                    .layout_probes
                    .entry(id)
                    .or_default()
                    .clone()
            });
            cx.notify();
            probes
        })
        .unwrap();
    wait_for_main_window(window, cx, "session hover actions", |_, _| {
        actions.iter().all(|probe| probe.get().is_some())
    })
    .await?;
    let boxes = actions.map(|probe| probe.get().unwrap());
    assert!(
        boxes.iter().all(|rect| rect.left() >= first_row.left()
            && rect.right() <= first_row.right()
            && (rect.center().y - first_row.center().y).abs() <= px(1.))
            && boxes
                .windows(2)
                .all(|pair| pair[0].right() <= pair[1].left()),
        "hover actions {boxes:?} must fit side by side in {first_row:?}"
    );
    let (first_panel, long) = measure_hover(window, cx, LONG_TASK).await?;
    assert!(first_panel.left() >= first_row.right() && first_panel.right() <= viewport.width);
    assert!(first_panel.top() >= px(0.) && first_panel.bottom() <= viewport.height);

    send_pointer(handle, cx, second_row.center(), PointerInput::Move)?;
    wait_for_main_window(
        window,
        cx,
        "only the neighbor session's task hover",
        |this, _| {
            hover_popup(this, NEIGHBOR_TASK).is_some() && hover_popup(this, LONG_TASK).is_none()
        },
    )
    .await?;
    let (second_panel, short) = measure_hover(window, cx, NEIGHBOR_TASK).await?;
    assert!(second_panel.left() >= second_row.right() && second_panel.right() <= viewport.width);
    assert!(
        long.size.width >= first_panel.size.width * 0.75 && long.right() <= first_panel.right(),
        "wrapped title must occupy the task body column: {long:?}, {first_panel:?}"
    );
    assert!(
        long.size.height >= short.size.height * 1.65,
        "long title must wrap inside the panel: long {long:?}, short {short:?}"
    );

    send_pointer(
        handle,
        cx,
        point(viewport.width - px(15.), viewport.height - px(35.)),
        PointerInput::Move,
    )?;
    wait_for_main_window(
        window,
        cx,
        "hover panels dismissed on pointer leave",
        |this, _| {
            hover_popup(this, NEIGHBOR_TASK).is_none() && hover_popup(this, LONG_TASK).is_none()
        },
    )
    .await?;
    Ok(())
}

#[test]
#[ignore = "requires locked Desktop packages and a hidden Windows GPUI window"]
fn installed_schedule_manager_without_host() -> io::Result<()> {
    exercise_main_panel(TestPanel::Schedules)
}

#[test]
#[ignore = "requires locked Desktop packages and a hidden Windows GPUI window"]
fn installed_plugin_manager_main_slot_without_host() -> io::Result<()> {
    exercise_main_panel(TestPanel::Manager)
}

#[test]
#[ignore = "requires the locked Desktop, loopback registry and a hidden GPUI window"]
fn installed_manager_window_installs_without_host() -> io::Result<()> {
    exercise_main_panel(TestPanel::Install)
}

#[test]
#[ignore = "uses the locked residual sidebar and a hidden Windows GPUI window"]
fn installed_schedule_manager_retains_owner_across_sidebar_start() -> io::Result<()> {
    exercise_main_panel(TestPanel::Switch)
}

#[test]
#[ignore = "requires the locked desktop and a local stdio MCP fixture"]
fn installed_global_close_releases_mcp_before_next_turn() -> io::Result<()> {
    verify_sidebar_release(false)
}

#[test]
#[ignore = "requires the locked desktop and a local stdio MCP fixture"]
fn installed_session_close_releases_host_before_next_turn() -> io::Result<()> {
    verify_sidebar_release(true)
}

fn exercise_preset_turn(
    home: std::path::PathBuf,
    workspace: std::path::PathBuf,
    children: crate::child_turns::ChildTurns,
    id: &str,
    with_mcp: bool,
) -> io::Result<()> {
    let cancel = Cancellation::with_timeout(std::time::Duration::from_secs(25))?;
    let data = home.join("sessions");
    let store = InteractiveSessions::open(&data)?;
    store.set_agent_preset(&workspace, id, "standard", false)?;
    let script = home.join("fixture-turn.json");
    let mut replies = vec![];
    if with_mcp {
        replies.push(json!({"calls":[{"name":"mcp__fixture__add","arguments":{"a":19,"b":23}}]}));
    }
    replies.push(json!({"text":["Done."]}));
    fs::write(&script, serde_json::to_vec(&replies)?)?;
    let mut lease = None;
    let outcome = dshr_agent_core::run_interactive_turn_with_preset(
        InteractiveTurn {
            data_dir: data,
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: if with_mcp {
                "Use the configured addition tool."
            } else {
                "Hello"
            }
            .into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(dshr_agent_core::InteractiveInput::default()),
            submitted_prompt: None,
            managed_provider_home: None,
            desktop_image_runtime: None,
            scripted_model: Some(script),
            allowed_tools: Default::default(),
        },
        |recorded, _| {
            let catalog =
                crate::delegation_preferences::TurnCatalog::read(&home, recorded, &cancel)?;
            lease = Some(catalog.lease);
            let mut preset = children.bind_runtime(&workspace, id, catalog.runtime);
            preset.mcp = crate::mcp::turn(
                &home,
                catalog.services,
                None,
                None,
                recorded,
                &workspace,
                id,
                &cancel,
            )?;
            if with_mcp {
                assert!(preset.mcp.is_some());
            }
            Ok(preset)
        },
        &cancel,
        &mut |_| Ok(()),
        None,
    )?;
    assert_eq!(outcome, TurnOutcome::Completed);
    let log = store.committed_log(&workspace, id)?;
    if with_mcp {
        assert!(log.events().iter().any(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"]
                    .to_string()
                    .contains("Fixture sum: 42")
        }));
    } else {
        assert!(
            !log.events()
                .iter()
                .any(|event| event["type"] == "tool/result")
        );
        assert!(
            log.events()
                .iter()
                .any(|event| event.to_string().contains("Done."))
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires the locked Desktop preset"]
fn installed_standard_turn_without_tools_or_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace)?;
    exercise_preset_turn(
        root.path().join("desktop"),
        workspace,
        crate::child_turns::ChildTurns::default(),
        "plain-turn",
        false,
    )
}

fn verify_sidebar_release(session: bool) -> io::Result<()> {
    use super::PluginsPage;
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    fs::create_dir_all(&workspace)?;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("compat/test-mcp-server.mjs");
    let launches = home.join("mcp-launches");
    fs::write(
        profile.join("cordis.patch.yml"),
        serde_json::to_vec(&json!([
            {"id":"mcp-manager","config":{"servers":{"fixture":{
                "transport":"stdio","command":"node","args":[script,"",launches],"enabled":true
            }}}}
        ]))?,
    )?;
    let (done, outcome) = std::sync::mpsc::channel();
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
        app.spawn(async move |cx| {
            let checked = async {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                let update = |cx: &mut AsyncApp, op: fn(&mut Conversation, &mut gpui::Context<Conversation>)| {
                    cx.update(|app| desktop.update(app, op)).unwrap()
                };
                let scheduler = cx.update(|app| desktop.update(app, |this, cx| {
                    this.schedule_service(cx).expect("Core scheduler")
                })).unwrap();
                for cycle in 0..2 {
                    let count = || fs::read_to_string(&launches).unwrap_or_default().lines().count();
                    let before = count();
                    if session {
                        update(cx, |this, cx| {
                            this.open_plugins(PluginsPage::Session, cx);
                            assert!(this.workspace_panel.is_some(), "{:?}", this.status);
                        });
                    } else {
                        update(cx, |this, cx| this.open_plugins(PluginsPage::Settings, cx));
                    }
                    while !cx.update(|app| {
                        let view = desktop.read(app);
                        let sidebar = view.embedded_sidebar.read(app);
                        if session {
                            !sidebar.started() && view.workspace_panel.as_ref().and_then(|p|p.catalog.as_ref()).is_some_and(|rows|!rows.is_empty())
                        } else {
                            assert!(!sidebar.started());
                            view.settings_generation().is_some()
                        }
                    }).unwrap() {
                        if std::time::Instant::now() >= deadline {
                            return Err(io::Error::other("sidebar did not become ready"));
                        }
                        cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
                    }
                    cx.update(|app| desktop.update(app, |this, cx| {
                        assert!(!scheduler.is_closed());
                        assert!(scheduler.commands.same_channel(&this.schedule_service(cx).unwrap().commands));
                    })).unwrap();
                    assert_eq!(count(), before, "opening a panel started an MCP server");
                    if cycle == 0 {
                        assert_eq!(before, 0);
                    }
                    let (profile_home, directory) = (home.clone(), workspace.clone());
                    let children = cx.update(|app| desktop.read(app).child_turns.clone()).unwrap();
                    cx.background_executor().spawn(async move {
                        exercise_preset_turn(profile_home, directory, children, &format!("while-open-{cycle}"), true)
                    }).await?;
                    let trace = fs::read_to_string(&launches)?;
                    let phases: Vec<_> = trace.lines().skip(before)
                        .map(|line| line.split_once(' ').unwrap().0).collect();
                    // The fixture rejects server/discover. The locked SDK then
                    // starts one stdio session for initialization and execution.
                    assert_eq!(phases, ["spawn", "server/discover", "spawn", "initialize", "tools/call"]);
                    if session {
                        update(cx, |this, cx| {
                            this.hide_workspace_panel();
                            assert!(this.workspace_panel.is_none());
                            assert!(!this.embedded_sidebar.read(cx).started());
                            this.new_session(cx);
                            assert!(this.workspace_panel.is_none());
                            assert!(!this.embedded_sidebar.read(cx).started());
                        });
                    } else {
                        update(cx, |this, cx| {
                            assert!(!this.embedded_sidebar.read(cx).started());
                            assert!(this.settings_generation().is_some());
                            this.open_plugins(PluginsPage::Manager, cx);
                            assert!(this.manager_panel_open());
                            assert!(!this.embedded_sidebar.read(cx).started());
                        });
                    }
                }
                if !session {
                    update(cx, |this, cx| {
                        this.open_plugins(PluginsPage::Manager, cx);
                        assert!(!this.manager_panel_open());
                    });
                }
                let (children, closing) = cx.update(|app| {
                    let view = desktop.read(app);
                    (view.child_turns.clone(), view.closing_hosts.clone())
                }).unwrap();
                cx.background_executor().spawn(async move {
                    let cancel = Cancellation::with_timeout(std::time::Duration::from_secs(25))?;
                    exercise_preset_turn(home, workspace, children, "after-close", true)?;
                    for receiver in &closing {
                        while !receiver.is_closed() {
                            cancel.check()?;
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    }
                    Ok::<_, io::Error>(())
                }).await?;
                update(cx, |this, cx| {
                    assert!(this.workspace_panel.is_none());
                    assert!(!this.embedded_sidebar.read(cx).started());
                });
                Ok::<_, io::Error>(())
            }.await;
            let _ = done.send(checked);
            cx.update(|app| app.quit()).unwrap();
        }).detach();
    });
    outcome.recv().map_err(io::Error::other)?
}

#[test]
#[ignore = "requires the locked settings Client and a hidden Windows GPUI window"]
fn installed_settings_window_without_host() -> io::Result<()> {
    exercise_main_panel(TestPanel::Settings)
}

#[test]
#[ignore = "uses a hidden Windows GPUI window"]
fn installed_child_panel_without_host() -> io::Result<()> {
    exercise_main_panel(TestPanel::Child)
}

#[test]
#[ignore = "uses a hidden Windows GPUI window and the pinned ConPTY provider"]
fn installed_workspace_panel_without_host() -> io::Result<()> {
    exercise_main_panel(TestPanel::Workspace)
}

enum TestPanel {
    Settings,
    Schedules,
    Switch,
    Manager,
    Install,
    Child,
    Workspace,
}

fn exercise_main_panel(panel: TestPanel) -> io::Result<()> {
    let manager = matches!(panel, TestPanel::Manager | TestPanel::Install);
    let install = matches!(panel, TestPanel::Install);
    let sidebar = matches!(panel, TestPanel::Switch);
    let settings = matches!(panel, TestPanel::Settings);
    let child = matches!(panel, TestPanel::Child);
    let workspace_panel = matches!(panel, TestPanel::Workspace);
    use super::PluginsPage;
    const PAGE: &str = "workspace.main";
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    let storage = home.join("official-desktop/storages");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&storage)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    let script = home.join("child-script.json");
    if workspace_panel {
        store.save_draft(&workspace, SECOND)?;
        store.rename(&workspace, SECOND, SECOND_TITLE, 181)?;
        fs::write(workspace.join("可见文件.txt"), "workspace file")?;
    }
    if !child {
        store.save_draft(&workspace, FIRST)?;
        store.rename(&workspace, FIRST, FIRST_TITLE, 180)?;
    } else {
        use dshr_session_log::{Encoding, V4SessionWriter};
        fs::write(
            &script,
            r#"[{"text":["Started child."," Finished child."],"delay_ms":800},{"text":["Queued response."," Cancelled tail."],"delay_ms":1100}]"#,
        )?;
        let parent = json!({"type":"session","version":4,"id":FIRST,"cwd":workspace,
            "createdAt":1,"isSeeded":false,"delegationDepth":0});
        drop(V4SessionWriter::create(
            &home.join("sessions"),
            Encoding::Zstandard,
            &parent,
            &[
                json!({"seq":0,"time":1,"type":"subagent/catalog","data":{"version":3,"childId":"worker",
                "childCreatedAt":1,"mode":"continuable","name":"worker","label":"Worker"}}),
            ],
        )?);
        let worker = json!({"type":"session","version":4,"id":"worker","cwd":workspace,"createdAt":1,
            "isSeeded":false,"origin":"subagent","parentSession":FIRST,"delegationDepth":1});
        drop(V4SessionWriter::create(
            &home.join("sessions"),
            Encoding::Zstandard,
            &worker,
            &[
                json!({"seq":0,"time":1,"type":"subagent/descriptor","data":{"version":3,"mode":"continuable",
                "provider":"spawn","label":"Worker","agentProvider":"deepseek-official","agentModel":"deepseek-flash",
                "agentReasoningEffort":"high","toolFilter":{"allow":["read"]}}}),
                json!({"seq":1,"time":1,"type":"sandbox/mode","data":{"mode":"read-only","source":"delegation"}}),
                json!({"seq":2,"time":1,"type":"approval/policy","data":{"policy":"never","source":"delegation"}}),
            ],
        )?);
        store.save_draft(&workspace, SECOND)?;
        for (id, parent, depth, mode) in [
            ("named", FIRST, 1, "continuable"),
            ("nested", "named", 2, "one-shot"),
            ("foreign", SECOND, 1, "continuable"),
        ] {
            let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,"createdAt":1,
                "isSeeded":false,"origin":"subagent","parentSession":parent,"delegationDepth":depth});
            let records = vec![
                json!({"seq":0,"time":1,"type":"subagent/descriptor","data":{"version":3,"mode":mode,"provider":"spawn","label":id}}),
                json!({"seq":1,"time":2,"type":"turn/start","data":{"turn":1}}),
                json!({"seq":2,"time":3,"type":"step/start","data":{"turn":1,"step":1}}),
                json!({"seq":3,"time":4,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],
                    "message":{"role":"assistant","id":"reply","source":{"kind":"model","provider":"scripted","model":"fixture"},
                    "content":[{"type":"text","text":format!("Reply from {id}")}]}}}),
                json!({"seq":4,"time":5,"type":"step/end","data":{"turn":1,"step":1}}),
                json!({"seq":5,"time":6,"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
            ];
            drop(V4SessionWriter::create(
                &home.join("sessions"),
                Encoding::Zstandard,
                &header,
                &records,
            )?);
        }
        for (parent, id) in [(SECOND, "foreign"), (FIRST, "nested"), (FIRST, FIRST)] {
            assert!(
                matches!(store.subagent_history(&workspace, FIRST, parent, id),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied)
            );
        }
        store.subagent_history(&workspace, FIRST, FIRST, "named")?;
    }
    let manifest = home.join("official-desktop/profiles/desktop/package.json");
    let registry = install
        .then(|| crate::compatibility_host::BundleRegistry::start(&home))
        .transpose()?;
    let path = storage.join("schedule.json");
    let task = json!({
        "record":{"id":"schedule-owner","kind":"after","title":"Read the report","prompt":"Read the fixture report","afterSeconds":60,
            "scheduledAt":"2099-01-01T00:00:00.000Z"},
        "involvedSessionIds":[FIRST],"status":"active","target":{"kind":"session","sessionId":FIRST},
        "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
    });
    if !manager && !settings {
        fs::write(
            &path,
            serde_json::to_vec(
                &json!({"unit":{"name":"schedule","version":2},"global":null,
            "tables":{"tasks":{"schedule-owner":task}}}),
            )?,
        )?;
    }
    let sessions = store.list()?;
    let (done, outcome) = std::sync::mpsc::channel();
    gpui::Application::new().with_assets(rok_ui::prelude::Assets).run(move |app| {
        rok_ui::init(app);
        CodeHighlights::install(app);
        let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1170.), px(780.)));
        let window = app.open_window(WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)), show: false, focus: false, ..Default::default()
        }, |window, app| app.new(|cx| {
            let mut view = Conversation::with_location(Ok(home), Ok(workspace), cx);
            view.main_window = Some(window.window_handle());
            view.session = Ok(FIRST.into());
            view.sessions = sessions;
            if child { view.child_turns = crate::child_turns::ChildTurns::new(Some(script)); }
            view.agent_preset_locked = true;
            view
        })).unwrap();
        let resize = window.update(app, |_, window, _| hidden_window_size(window, bounds.size)).unwrap();
        app.spawn(async move |cx| {
            let checked = async {
                resize()?;
                if workspace_panel {
                    return crate::conversation::workspace_panel::exercise(window, cx).await;
                }
                if child {
                    use crate::conversation::session_transcript::Row;
                    let contains = |this: &Conversation, wanted: &str| {
                        this.child_panel.as_ref().and_then(|panel| panel.rows.as_ref()).is_some_and(|rows|
                            (0..rows.len()).any(|index| matches!(rows.get(index), Some(Row::Message(msg)) if msg.text == wanted)))
                    };
                    let mut lease = window.update(cx, |this, _, cx| {
                        let scope = this.selected_scope().unwrap();
                        this.react_workspace.subagent_projections = Some((scope.clone(), json!({
                            FIRST: {"values":{"subagentCatalog":[{"id":"named","mode":"continuable"},{"id":"worker","mode":"continuable"}]}},
                            "named": {"values":{"subagentCatalog":[{"id":"nested","mode":"one-shot"}]}}
                        })));
                        this.open_catalog_child(FIRST, FIRST.into(), "named".into(), "continuable", true, cx);
                        this.child_turns.observe_native_child(&scope.0, FIRST, "named", Cancellation::default(),
                            dshr_agent_core::InteractiveInput::default())
                    }).unwrap()?;
                    wait_for_main_window(window, cx, "native child transcript", |this, _| {
                        contains(this, "Reply from named") && this.child_panel.as_ref().is_some_and(|p| p.running && !p.full)
                    }).await?;
                    use dshr_agent_core::{AssistantDelta, Notification, ModelDelta, TextKind};
                    lease(Notification::AssistantDelta(AssistantDelta { turn:2, step:1, time:7, started_after_seq:5,
                        block:ModelDelta::Text { index:0, kind:TextKind::Text, text:"Live child output" } }))?;
                    wait_for_main_window(window, cx, "live child delta", |this, _| contains(this, "Live child output")).await?;
                    window.update(cx, |this, _, cx| {
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.open_catalog_child(FIRST, "named".into(), "nested".into(), "one-shot", false, cx);
                    }).unwrap();
                    drop(lease);
                    wait_for_main_window(window, cx, "nested child conversation", |this, _| {
                        contains(this, "Reply from nested") && !contains(this, "Live child output")
                            && this.child_panel.as_ref().is_some_and(|p| p.full && !p.running)
                    }).await?;
                    window.update(cx, |this, _, cx| {
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.open_catalog_child(FIRST, FIRST.into(), "worker".into(), "continuable", true, cx);
                    }).unwrap();
                    wait_for_main_window(window, cx, "continuable child", |this, _| {
                        this.child_panel.as_ref().is_some_and(|panel| panel.ready_to_send())
                    }).await?;
                    window.update(cx, |this, _, cx| this.test_child_message("Resume worker", cx)).unwrap();
                    wait_for_main_window(window, cx, "child delivery", |this, _|
                        contains(this, "Started child.") && this.child_panel.as_ref().is_some_and(|p| p.ready_to_send())).await?;
                    window.update(cx, |this, _, cx| this.test_child_message("Queued input", cx)).unwrap();
                    wait_for_main_window(window, cx, "next child turn", |this, _| contains(this, "Queued response.")).await?;
                    window.update(cx, |this, _, cx| this.stop_child(this.child_panel.as_ref().unwrap().ticket, cx)).unwrap();
                    wait_for_main_window(window, cx, "child interrupted", |this, _| {
                        this.child_panel.as_ref().is_some_and(|p| !p.running) && contains(this, "Queued input")
                    }).await?;
                    window.update(cx, |this, _, cx| {
                        assert!(!contains(this, "Queued response. Cancelled tail."));
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.close_session_plugins(cx);
                        assert!(this.child_panel.is_none());
                    }).unwrap();
                    return Ok(());
                }
                if settings {
                    const SEAT: &str = "workspace.settings";
                    let exe = crate::compatibility_host::desktop_installation()?;
                    let mut archive = crate::react_archive::Archive::open(&exe.with_file_name("resources/app.asar"))?;
                    let manifest_json: Value = serde_json::from_slice(&archive.read("package.json", "")?)?;
                    assert_eq!(manifest_json["version"], "0.4.0-rc.2");
                    let control = |this: &Conversation, label: &str| seat(this, SEAT)?.find(|node|
                        node.handles("click") && !node.disabled && node.label.as_deref() == Some(label))
                        .map(|node| (node.id, node.selected));
                    let patch = manifest.with_file_name("cordis.patch.yml");
                    for expected in [true, false] {
                        window.update(cx, |this, _, cx| {
                            this.open_hosted_desktop_settings(cx);
                            assert!(this.settings_generation().is_some());
                            assert!(!this.embedded_sidebar.read(cx).started());
                        }).unwrap();
                        wait_for_main_window(window, cx, "settings form ready", |this, _| {
                            control(this, "登录 DeepSeek").is_some()
                                && control(this, "显示代码工作视图").is_some_and(|(_, value)| value == expected)
                        }).await?;
                        let find_group = |this: &Conversation, label: &str| seat(this, SEAT)?.find(|node|
                            node.handles("click") && !node.disabled && node.find(|text|
                                text.text.as_deref() == Some(label)).is_some()).map(|node| node.id);
                        window.update(cx, |this, _, _| {
                            let tab = find_group(this, "Agent 预设").expect("preset settings");
                            this.react_workspace.event(tab, "click", json!({}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "preset roster", |this, _| {
                            control(this, "设为新任务默认: 聊天模式").is_some()
                        }).await?;
                        if expected {
                            window.update(cx, |this, _, _| {
                                let id = control(this, "设为新任务默认: PTC 模式").unwrap().0;
                                this.react_workspace.event(id, "click", json!({}));
                            }).unwrap();
                            wait_for_main_window(window, cx, "PTC default saved", |this, _| {
                                control(this, "设为新任务默认: 标准模式").is_some()
                                    && this.preset_menu.default_preset.as_deref() == Some("ptc")
                            }).await.map_err(|err| {
                                let (menu, labels) = window.update(cx, |this, _, _| {
                                    let mut labels = Vec::new();
                                    if let Some(panel) = seat(this, SEAT) {
                                        panel.visit(&mut |node| labels.extend(node.label.iter().chain(&node.text).cloned()));
                                    }
                                    (this.preset_menu.default_preset.clone(), labels)
                                }).unwrap();
                                let saved = fs::read_to_string(&patch).is_ok_and(|text| text.contains("selectedDefault: ptc"));
                                io::Error::other(format!("{err}, saved {saved}, menu {menu:?}, labels {labels:?}"))
                            })?;
                        } else {
                            window.update(cx, |this, _, _| {
                                let panel = seat(this, SEAT).unwrap();
                                assert!(panel.find(|n| n.text.as_deref() == Some("PTC 模式")).is_none());
                            }).unwrap();
                        }
                        window.update(cx, |this, _, _| {
                            let tab = find_group(this, "通用设置").expect("general settings");
                            this.react_workspace.event(tab, "click", json!({}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "back to general", |this, _| {
                            control(this, "显示代码工作视图").is_some()
                        }).await?;
                        if expected {
                            window.update(cx, |this, _, cx| {
                                assert!(!this.embedded_sidebar.read(cx).started());
                                let id = control(this, "显示代码工作视图").unwrap().0;
                                this.react_workspace.event(id, "click", json!({}));
                            }).unwrap();
                            wait_for_main_window(window, cx, "settings saved", |this, _| {
                                control(this, "显示代码工作视图").is_some_and(|(_, value)| !value)
                                    && fs::read_to_string(&patch).is_ok_and(|text| text.contains("enabled: false"))
                            }).await?;
                        }
                        window.update(cx, |this, _, _| {
                            let panel = seat(this, SEAT).unwrap();
                            for expected in ["0.4.0-rc.2", "版本与更新", "数据管理", "会话偏好"] {
                                assert!(panel.find(|node| node.text.as_deref().is_some_and(|text| text.contains(expected))).is_some(), "{expected}");
                            }
                            assert!(find_group(this, "内置插件").is_none());
                            assert!(find_group(this, "Agent 预设").is_some());
                            assert!(control(this, "在使用官方模型 API 时上传 Session Log").is_some());
                            let id = find_group(this, "模型").expect("models section");
                            this.react_workspace.event(id, "click", json!({}));
                        }).unwrap();
                        // A fresh profile can enter setup directly, without the edit button.
                        wait_for_main_window(window, cx, "model provider list", |this, _| {
                            control(this, "编辑 DeepSeek (deepseek-official)").is_some()
                                || this.react_workspace.panel_inputs.values().any(|field| field.masked)
                        }).await.map_err(|err| {
                            let mut labels = Vec::new();
                            window.update(cx, |this, _, _| {
                                if let Some(panel) = seat(this, SEAT) {
                                    panel.visit(&mut |node| labels.extend(node.label.iter().chain(&node.text).cloned()));
                                }
                            }).unwrap();
                            io::Error::other(format!("{err}: {labels:?}"))
                        })?;
                        window.update(cx, |this, _, _| {
                            if let Some((id, _)) = control(this, "编辑 DeepSeek (deepseek-official)") {
                                this.react_workspace.event(id, "click", json!({}));
                            }
                        }).unwrap();
                        wait_for_main_window(window, cx, "masked model credential input", |this, _| {
                            this.react_workspace.panel_inputs.values().any(|field| field.masked)
                        }).await?;
                        window.update(cx, |this, _, _| {
                            let panel = seat(this, SEAT).unwrap();
                            assert!(panel.find(|node| node.text.as_deref().is_some_and(|text| text.contains("预览版说明"))).is_none());
                            let add = find_group(this, "添加模型提供商").expect("add model provider button");
                            this.react_workspace.event(add, "click", json!({}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "add custom model mode", |this, _| {
                            this.react_workspace.client.error.is_none()
                                && (find_group(this, "自定义模型 API").is_some() || find_group(this, "创建提供商").is_some())
                        }).await?;
                        window.update(cx, |this, _, _| {
                            if let Some(custom) = find_group(this, "自定义模型 API") {
                                this.react_workspace.event(custom, "click", json!({}));
                            }
                        }).unwrap();
                        wait_for_main_window(window, cx, "custom model form", |this, _| {
                            this.react_workspace.client.error.is_none()
                                && find_group(this, "创建提供商").is_some()
                                && find_group(this, "添加模型").is_some()
                        }).await?;
                        window.update(cx, |this, _, _| {
                            let add_model = find_group(this, "添加模型").expect("add custom model row button");
                            this.react_workspace.event(add_model, "click", json!({}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "custom model checkboxes", |this, _| {
                            this.react_workspace.client.error.is_none()
                                && seat(this, SEAT).is_some_and(|panel| panel.find(|node| {
                                    node.dom_role.as_deref() == Some("checkbox")
                                }).is_some())
                        }).await?;
                        if expected {
                            use std::io::{Read as _, Write as _};
                            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
                            let addr = listener.local_addr()?;
                            let server = std::thread::spawn(move || {
                                for _ in 0..2 {
                                    let (mut stream, _) = listener.accept().unwrap();
                                    let mut buf = [0u8; 4096];
                                    let read = stream.read(&mut buf).unwrap();
                                    let req = String::from_utf8_lossy(&buf[..read]);
                                    assert!(req.starts_with("GET /v1/models "), "{req}");
                                    let body = r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"o3-mini"}]}"#;
                                    let response = format!(
                                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                        body.len(),
                                        body
                                    );
                                    stream.write_all(response.as_bytes()).unwrap();
                                }
                            });
                            let base_url = format!("http://{addr}/v1");
                            window.update(cx, |this, _, cx| {
                                let input_id = seat(this, SEAT)
                                    .unwrap()
                                    .find(|node| node.input.is_some() && node.label.as_deref() == Some("API 地址"))
                                    .expect("custom provider base URL input")
                                    .id;
                                this.react_workspace
                                    .panel_inputs
                                    .get(&input_id)
                                    .expect("base URL TextField")
                                    .state
                                    .update(cx, |state, cx| state.set_text(&base_url, cx));
                            }).unwrap();
                            wait_for_main_window(window, cx, "fetch models enabled", |this, _| {
                                find_group(this, "获取可用模型").is_some()
                            }).await?;
                            window.update(cx, |this, _, _| {
                                let fetch = find_group(this, "获取可用模型").expect("fetch models button");
                                this.react_workspace.event(fetch, "click", json!({}));
                            }).unwrap();
                            wait_for_main_window(window, cx, "model picker dialog open", |this, _| {
                                this.react_workspace.client.error.is_none()
                                    && this.react_workspace.dialog().is_some_and(|dialog| {
                                        dialog.portal
                                            && dialog.dom_role.as_deref() == Some("dialog")
                                            && dialog.label.as_deref() == Some("选择模型")
                                    })
                            }).await?;
                            key(window.into(), cx, "escape");
                            wait_for_main_window(window, cx, "Escape closes model picker and keeps settings open", |this, window| {
                                this.react_workspace.dialog().is_none()
                                    && this.settings_generation().is_some()
                                    && this.settings_focus.is_focused(window)
                            }).await.map_err(|err| {
                                let (dialog_label, settings_gen, settings_focused, client_error) = window.update(cx, |this, window, _| {
                                    (
                                        this.react_workspace.dialog().and_then(|d| d.label.clone()),
                                        this.settings_generation(),
                                        this.settings_focus.is_focused(window),
                                        this.react_workspace.client.error.clone(),
                                    )
                                }).unwrap();
                                io::Error::other(format!("{err}: dialog={dialog_label:?} settings_gen={settings_gen:?} settings_focused={settings_focused} client_error={client_error:?}"))
                            })?;
                            window.update(cx, |this, _, _| {
                                let fetch = find_group(this, "获取可用模型").expect("fetch models button");
                                this.react_workspace.event(fetch, "click", json!({}));
                            }).unwrap();
                            wait_for_main_window(window, cx, "model picker reopened", |this, _| {
                                this.react_workspace.dialog().is_some_and(|dialog| {
                                    dialog.label.as_deref() == Some("选择模型")
                                })
                            }).await?;
                            window.update(cx, |this, _, _| {
                                let dialog = this.react_workspace.dialog().unwrap();
                                let adopt = dialog
                                    .find(|node| {
                                        node.handles("click")
                                            && !node.disabled
                                            && node.find(|text| text.text.as_deref() == Some("更新列表")).is_some()
                                    })
                                    .expect("adopt models button")
                                    .id;
                                this.react_workspace.event(adopt, "click", json!({}));
                            }).unwrap();
                            wait_for_main_window(window, cx, "adopted discovered models", |this, _| {
                                this.react_workspace.dialog().is_none()
                                    && seat(this, SEAT).is_some_and(|panel| {
                                        panel.find(|node| node.text.as_deref() == Some("gpt-4o")).is_some()
                                    })
                            }).await?;
                            server.join().unwrap();
                        }
                        window.update(cx, |this, _, cx| {
                            assert!(!this.embedded_sidebar.read(cx).started());
                            let id = control(this, "关闭").unwrap().0;
                            this.react_workspace.event(id, "click", json!({}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "settings released", |this, _| {
                            this.workspace_panel.is_none() && this.settings_generation().is_none()
                                && this.react_workspace.settings.is_none() && seat(this, SEAT).is_none()
                        }).await?;
                    }
                    return Ok(());
                }
                if manager {
                    let menu = |this: &Conversation| seat(this, "sidebar.navigation")?.find(|node|
                        node.handles("click") && !node.disabled && node.label.as_deref() == Some("插件")).map(|node| node.id);
                    wait_for_main_window(window, cx, "plugin navigation", |this, _| menu(this).is_some()).await?;
                    window.update(cx, |this, _, cx| {
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.react_workspace.event(menu(this).unwrap(), "click", json!({}));
                    }).unwrap();
                    let toggle = |this: &Conversation, enabled: bool| seat(this, PAGE)?.find(|node|
                        node.handles("click") && !node.disabled && node.selected == enabled
                            && node.label.as_deref() == Some("启用 自动授权审查")).map(|node| node.id);
                    let more = |this: &Conversation| seat(this, PAGE)?.find(|node|
                        node.handles("click") && node.find(|child| child.text.as_deref() == Some("更多")).is_some()
                    ).map(|node| node.id);
                    wait_for_main_window(window, cx, "original plugin manager", |this, _| {
                        toggle(this, false).is_some() || more(this).is_some()
                    }).await?;
                    let press = |cx: &mut AsyncApp, label: &str| window.update(cx, |this, _, _| {
                        let button = seat(this, PAGE).unwrap().find(|node| node.handles("click")
                            && node.label.as_deref() == Some(label)).unwrap_or_else(|| panic!("detail navigation {label}")).id;
                        this.react_workspace.event(button, "click", json!({}));
                    }).unwrap();
                    let patch = manifest.with_file_name("cordis.patch.yml");
                    let card = |this: &Conversation, name: &str| seat(this, PAGE)?.find(|node|
                        node.handles("click") && !node.disabled && node.label.as_deref() == Some(name)).map(|node| node.id);
                    wait_for_main_window(window, cx, "built-in plugin configuration cards", |this, _| {
                        card(this, "查看 Agent 循环").is_some() && card(this, "查看 终端").is_some()
                    }).await?;
                    if !install {
                        let original = if patch.exists() { fs::read_to_string(&patch)? } else { "[]\n".into() };
                        fs::create_dir_all(patch.parent().unwrap())?;
                        fs::write(&patch, "- id: ui-settings-agent-loop\n  disabled: true\n")?;
                        wait_for_main_window(window, cx, "external card revocation", |this, _| {
                            card(this, "查看 Agent 循环").is_none() && card(this, "查看 终端").is_some()
                        }).await?;
                        fs::write(&patch, &original)?;
                        wait_for_main_window(window, cx, "restored configuration grant", |this, _| {
                            card(this, "查看 Agent 循环").is_some()
                        }).await?;
                    }
                    press(cx, "查看 Agent 循环");
                    let field = |this: &Conversation| seat(this, PAGE)?.find(|node| node.input.is_some()).map(|node| node.id);
                    wait_for_main_window(window, cx, "numeric plugin setting", |this, _| field(this).is_some()).await?;
                    window.update(cx, |this, _, _| {
                        let id = field(this).unwrap();
                        assert!(this.react_workspace.panel_inputs.contains_key(&id));
                        this.react_workspace.event(id, "change", json!({"value":"3"}));
                    }).unwrap();
                    wait_for_main_window(window, cx, "configuration edit", |this, _| card(this, "保存").is_some()).await?;
                    press(cx, "保存");
                    wait_for_main_window(window, cx, "committed plugin setting", |this, _| {
                        card(this, "恢复默认").is_some() && card(this, "保存").is_none()
                            && fs::read_to_string(&patch).is_ok_and(|text| text.contains("maxParallelToolCalls"))
                    }).await?;
                    press(cx, "返回插件");
                    wait_for_main_window(window, cx, "configuration list", |this, _| card(this, "查看 终端").is_some()).await?;
                    press(cx, "查看 终端");
                    wait_for_main_window(window, cx, "shell configuration", |this, _| {
                        seat(this, PAGE).is_some_and(|page| page.find(|node| node.text.as_deref() == Some("命令超时（毫秒）")).is_some())
                            && field(this).is_some()
                    }).await?;
                    press(cx, "返回插件");
                    wait_for_main_window(window, cx, "back to installed packages", |this, _| {
                        toggle(this, false).is_some() || more(this).is_some()
                    }).await?;
                    let experimental = window.update(cx, |this, _, _| {
                        if toggle(this, false).is_none() && let Some(id) = more(this) {
                            this.react_workspace.event(id, "click", json!({}));
                            return true;
                        }
                        false
                    }).unwrap();
                    wait_for_main_window(window, cx, "experimental packages", |this, _| toggle(this, false).is_some()).await?;
                    press(cx, "查看 自动授权审查");
                    wait_for_main_window(window, cx, "bundled detail and decoded preview", |this, _| {
                        this.react_workspace.panel_documents.values().any(|(text, document)| {
                            text.contains("自动审查") && text.split_once("](").and_then(|(_, rest)| rest.split_once(')'))
                                .is_some_and(|(key, _)| key.starts_with("dshr-detail:") && document.has_image(key))
                        })
                    }).await?;
                    press(cx, if experimental { "返回 实验性插件" } else { "返回插件" });
                    wait_for_main_window(window, cx, "back to bundle list", |this, _| {
                        this.react_workspace.panel_documents.is_empty() && toggle(this, false).is_some()
                    }).await?;
                    window.update(cx, |this, _, cx| {
                        assert!(!this.embedded_sidebar.read(cx).started());
                        let button = toggle(this, false).unwrap();
                        this.react_workspace.event(button, "click", json!({}));
                    }).unwrap();
                    wait_for_main_window(window, cx, "bundle enabled", |this, _| {
                        toggle(this, true).is_some()
                    }).await?;
                    let selected = || fs::read(&manifest).ok().and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                        .is_some_and(|value| value["dsh"]["profile"]["bundles"].as_array().unwrap()
                            .iter().any(|b| b == "@deepseek-ai/dsh-experimental-auto-review"));
                    assert!(selected());
                    window.update(cx, |this, _, _| {
                        let button = toggle(this, true).unwrap();
                        this.react_workspace.event(button, "click", json!({}));
                    }).unwrap();
                    wait_for_main_window(window, cx, "bundle disabled", |this, _| {
                        !selected() && toggle(this, false).is_some()
                    }).await?;
                    if experimental {
                        press(cx, "返回插件");
                        wait_for_main_window(window, cx, "manager home", |this, _| more(this).is_some()).await?;
                    }
                    press(cx, "添加插件");
                    wait_for_main_window(window, cx, "package source dialog", |this, _| {
                        seat(this, PAGE).is_some_and(|page| page.find(|node|
                            node.label.as_deref() == Some("包名或地址")).is_some())
                    }).await?;
                    wait_for_main_window(window, cx, "package source lookup finished", |this, _| {
                        this.react_workspace.registry_reply.as_ref().is_some_and(|answer| {
                            assert_eq!(answer["ok"], true, "{answer}");
                            assert!(answer["value"]["fallbackRegistries"].is_array());
                            this.react_workspace.panel_reads.is_empty()
                        })
                    }).await?;
                    if let Some(registry) = registry {
                        const SPEC: &str = "dshr-fixture-bundle@1.0.0";
                        let field = |this: &Conversation| seat(this, PAGE)?.find(|node|
                            node.label.as_deref() == Some("包名或地址")).map(|node| node.id);
                        window.update(cx, |this, _, _| {
                            let reply = this.react_workspace.registry_reply.as_ref().unwrap();
                            assert_eq!(reply["value"]["registry"], registry.url);
                            this.react_workspace.event(field(this).unwrap(), "change", json!({"value":SPEC}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "package name", |this, _| {
                            seat(this, PAGE).is_some_and(|page| page.find(|node|
                                node.input.as_ref().is_some_and(|field| field.value == SPEC)).is_some())
                        }).await?;
                        window.update(cx, |this, _, _| {
                            this.react_workspace.event(field(this).unwrap(), "key", json!({"key":"Enter"}));
                        }).unwrap();
                        wait_for_main_window(window, cx, "installed package and activation prompt", |this, _| {
                            manifest.parent().unwrap().join("node_modules/dshr-fixture-bundle/package.json").is_file()
                                && seat(this, PAGE).is_some_and(|page| page.find(|node|
                                    node.text.as_deref() == Some("立即启用") || node.label.as_deref() == Some("立即启用")).is_some())
                        }).await.inspect_err(|_| {
                            let _ = window.update(cx, |this, _, _| {
                                if let Some(page) = seat(this, PAGE) {
                                    page.visit(&mut |node| {
                                        if let Some(text) = &node.text { eprintln!("{text}"); }
                                    });
                                }
                            });
                        })?;
                        let profile: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
                        assert!(profile["dependencies"]["dshr-fixture-bundle"].is_string());
                        assert!(!profile["dsh"]["profile"]["bundles"].as_array().unwrap()
                            .iter().any(|item| item == "dshr-fixture-bundle"));
                        registry.close()?;
                    }
                    window.update(cx, |this, _, cx| {
                        assert!(!this.embedded_sidebar.read(cx).started());
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.react_workspace.event(menu(this).unwrap(), "click", json!({}));
                    }).unwrap();
                    wait_for_main_window(window, cx, "manager released", |this, _| {
                        seat(this, PAGE).is_none() && this.react_workspace.manager.is_none()
                            && this.react_workspace.profile_watch.is_none()
                    }).await?;
                    return Ok(());
                }
                let (finish, active) = async_channel::bounded(1);
                let original = window.update(cx, |this, _, cx| {
                    let original = this.schedule_service(cx).expect("Core scheduler");
                    if sidebar {
                        // Keep a turn active across global panel changes.
                        this.turn_completion = Some(active);
                        this.open_plugins(PluginsPage::Settings, cx);
                        assert!(this.settings_generation().is_some());
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.open_plugins(PluginsPage::Manager, cx);
                        assert!(this.manager_panel_open());
                    }
                    this.open_plugins(PluginsPage::Schedules, cx);
                    original
                }).unwrap();
                if sidebar {
                    window.update(cx, |this, _, cx| {
                        assert!(this.turn_completion.is_some());
                        assert!(!this.embedded_sidebar.read(cx).started());
                        assert!(this.closing_hosts.is_empty());
                    }).unwrap();
                }
                let button = |this: &Conversation, label: &str| seat(this, PAGE)?.find(|node|
                    node.handles("click") && (node.label.as_deref() == Some(label)
                        || node.find(|part| part.text.as_deref() == Some(label)).is_some())).map(|node| node.id);
                wait_for_main_window(window, cx, "schedule manager task row", |this, _| {
                    button(this, "Read the report").is_some() && this.react_workspace.panel_inputs.len() == 1
                }).await?;
                let press = |cx: &mut AsyncApp, label| window.update(cx, |this, _, _| {
                    let id = button(this, label).expect("loaded manager button");
                    this.react_workspace.event(id, "click", json!({}));
                }).unwrap();
                press(cx, "Read the report");
                wait_for_main_window(window, cx, "editable schedule detail", |this, _| {
                    button(this, "暂停任务").is_some() && this.react_workspace.panel_inputs.len() >= 3
                }).await?;
                press(cx, "暂停任务");
                wait_for_main_window(window, cx, "schedule pause committed", |_, _| {
                    fs::read(&path).ok().and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                        .is_some_and(|value| value["tables"]["tasks"]["schedule-owner"]["status"] == "paused")
                }).await?;
                window.update(cx, |this, _, cx| {
                    assert!(!this.embedded_sidebar.read(cx).started());
                    assert!(this.workspace_panel.is_none());
                    assert!(!original.is_closed());
                    assert!(original.commands.same_channel(&this.schedule_service(cx).unwrap().commands));
                    this.dismiss_plugin_panel(cx);
                }).unwrap();
                if sidebar {
                    drop(finish);
                    let stopped = window.update(cx, |this, _, cx| {
                        this.turn_completion = None;
                        assert!(!this.embedded_sidebar.read(cx).started());
                        this.closing_hosts.clone()
                    }).unwrap();
                    for done in stopped {
                        let _ = done.recv().await;
                    }
                    assert!(!original.is_closed());
                }
                wait_for_main_window(window, cx, "editor cleanup", |this, _| {
                    seat(this, PAGE).is_none() && this.react_workspace.panel_inputs.is_empty()
                }).await?;
                Ok::<_, io::Error>(())
            }.await;
            let _ = done.send(checked);
            cx.update(|app| app.quit()).unwrap();
        }).detach();
    });
    outcome.recv().map_err(io::Error::other)?
}

#[test]
#[ignore = "uses a locked Desktop installation and hidden GPUI window"]
fn installed_session_panel_toggle_hides_and_shows_visible_panel() -> io::Result<()> {
    use dshr_session_log::{Encoding, V4SessionWriter};

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    let id = "session-panel-toggle";
    let header = json!({
        "type": "session", "version": 4, "id": id, "cwd": workspace,
        "createdAt": 1, "isSeeded": false, "delegationDepth": 0
    });
    drop(V4SessionWriter::create(
        &home.join("sessions"),
        Encoding::Zstandard,
        &header,
        &[
            json!({"seq":0,"time":1,"type":"turn/start","data":{"turn":1}}),
            json!({"seq":1,"time":2,"type":"step/start","data":{"turn":1,"step":1}}),
            json!({"seq":2,"time":3,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],
            "message":{"role":"assistant","id":"reply","source":{"kind":"model","provider":"scripted","model":"fixture"},
            "content":[{"type":"text","text":"Ready"}]}}}),
            json!({"seq":3,"time":4,"type":"step/end","data":{"turn":1,"step":1}}),
            json!({"seq":4,"time":5,"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
        ],
    )?);
    let history = store.history(&workspace, id)?;
    let sessions = store.list()?;
    let (send, result) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1600.), px(900.)));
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
                            let mut view =
                                Conversation::with_location(Ok(home), Ok(workspace.clone()), cx);
                            view.main_window = Some(window.window_handle());
                            view.sessions = sessions;
                            view.restore(workspace, id.into(), history, cx);
                            view
                        })
                    },
                )
                .unwrap();
            let resize = window
                .update(app, |_, window, _| hidden_window_size(window, bounds.size))
                .unwrap();
            let handle: AnyWindowHandle = window.into();
            app.spawn(async move |cx| {
                let checked = async {
                    resize()?;
                    let vp_w = window
                        .update(cx, |_, window, _| window.viewport_size().width)
                        .unwrap();
                    fn find_toggle(this: &Conversation) -> Option<&Node> {
                        seat(this, "conversation.session.header")?.find(|node| {
                            node.handles("click")
                                && node
                                    .title
                                    .as_deref()
                                    .is_some_and(|t| t.contains("会话面板"))
                        })
                    }
                    wait_for_main_window(window, cx, "session panel toggle ready", |this, _| {
                        find_toggle(this).is_some()
                    })
                    .await?;

                    // Overlay mode (default window size with left sidebar open keeps main width < 1092 at 125% DPI).
                    let started_overlay = window
                        .update(cx, |this, _, _| {
                            find_toggle(this)
                                .is_some_and(|node| node.title.as_deref() == Some("显示会话面板"))
                                && seat(this, "session.panel").is_none()
                        })
                        .unwrap();
                    if started_overlay {
                        let toggle_probe = window
                            .update(cx, |this, _, cx| {
                                let toggle_id = find_toggle(this).unwrap().id;
                                let probe = this
                                    .react_workspace
                                    .layout_probes
                                    .entry(toggle_id)
                                    .or_default()
                                    .clone();
                                cx.notify();
                                probe
                            })
                            .unwrap();
                        wait_for_main_window(window, cx, "overlay toggle bounds measured", |_, _| {
                            toggle_probe.get().is_some()
                        })
                        .await?;
                        let toggle_bounds = toggle_probe.get().unwrap();
                        click(handle, cx, toggle_bounds.center())?;
                        wait_for_main_window(window, cx, "overlay session.panel shown after click", |this, _| {
                            seat(this, "session.panel").is_some()
                                && find_toggle(this)
                                    .is_some_and(|node| node.title.as_deref() == Some("隐藏会话面板"))
                        })
                        .await?;
                        let panel_probe = window
                            .update(cx, |this, _, cx| {
                                let panel_id = seat(this, "session.panel").unwrap().id;
                                let probe = this
                                    .react_workspace
                                    .layout_probes
                                    .entry(panel_id)
                                    .or_default()
                                    .clone();
                                cx.notify();
                                probe
                            })
                            .unwrap();
                        wait_for_main_window(window, cx, "overlay session.panel bounds measured", |_, _| {
                            panel_probe.get().is_some()
                        })
                        .await?;
                        let panel_bounds = panel_probe.get().unwrap();
                        assert!(
                            panel_bounds.size.width >= px(260.)
                                && panel_bounds.size.height > px(20.)
                                && panel_bounds.left() >= px(0.)
                                && panel_bounds.right() <= vp_w,
                            "overlay session.panel must be visibly positioned inside window (vp_w={vp_w:?}): {panel_bounds:?}"
                        );
                        click(handle, cx, toggle_bounds.center())?;
                        wait_for_main_window(window, cx, "overlay session.panel hidden after second click", |this, _| {
                            seat(this, "session.panel").is_none()
                                && find_toggle(this)
                                    .is_some_and(|node| node.title.as_deref() == Some("显示会话面板"))
                        })
                        .await?;
                    }

                    // Docked mode (collapse left sidebar so main width >= 1092).
                    window
                        .update(cx, |this, _, cx| {
                            if !this.left_sidebar_collapsed() {
                                this.set_left_sidebar_collapsed(true, cx);
                            }
                        })
                        .unwrap();
                    wait_for_main_window(window, cx, "docked session.panel and toggle ready", |this, _| {
                        seat(this, "session.panel").is_some()
                            && find_toggle(this)
                                .is_some_and(|node| node.title.as_deref() == Some("隐藏会话面板"))
                    })
                    .await?;
                    let (panel_probe, toggle_probe) = window
                        .update(cx, |this, _, cx| {
                            let panel_id = seat(this, "session.panel").unwrap().id;
                            let toggle_id = find_toggle(this).unwrap().id;
                            let panel_probe = this
                                .react_workspace
                                .layout_probes
                                .entry(panel_id)
                                .or_default()
                                .clone();
                            panel_probe.set(None);
                            let toggle_probe = this
                                .react_workspace
                                .layout_probes
                                .entry(toggle_id)
                                .or_default()
                                .clone();
                            toggle_probe.set(None);
                            cx.notify();
                            (panel_probe, toggle_probe)
                        })
                        .unwrap();
                    wait_for_main_window(window, cx, "docked session.panel and toggle bounds measured", |_, _| {
                        panel_probe.get().is_some() && toggle_probe.get().is_some()
                    })
                    .await?;
                    let panel_bounds = panel_probe.get().unwrap();
                    let toggle_bounds = toggle_probe.get().unwrap();
                    assert!(
                        panel_bounds.size.width >= px(280.)
                            && panel_bounds.size.height > px(20.)
                            && panel_bounds.left() >= px(0.)
                            && panel_bounds.right() <= vp_w,
                        "docked session.panel must be visibly positioned inside window (vp_w={vp_w:?}): {panel_bounds:?}"
                    );
                    click(handle, cx, toggle_bounds.center())?;
                    wait_for_main_window(window, cx, "docked session.panel hidden after click", |this, _| {
                        seat(this, "session.panel").is_none()
                            && find_toggle(this)
                                .is_some_and(|node| node.title.as_deref() == Some("显示会话面板"))
                    })
                    .await?;
                    click(handle, cx, toggle_bounds.center())?;
                    wait_for_main_window(window, cx, "docked session.panel shown again after second click", |this, _| {
                        seat(this, "session.panel").is_some()
                            && find_toggle(this)
                                .is_some_and(|node| node.title.as_deref() == Some("隐藏会话面板"))
                    })
                    .await?;
                    let reopened_probe = window
                        .update(cx, |this, _, cx| {
                            let panel_id = seat(this, "session.panel").unwrap().id;
                            let probe = this
                                .react_workspace
                                .layout_probes
                                .entry(panel_id)
                                .or_default()
                                .clone();
                            cx.notify();
                            probe
                        })
                        .unwrap();
                    wait_for_main_window(window, cx, "reopened docked session.panel bounds measured", |_, _| {
                        reopened_probe.get().is_some()
                    })
                    .await?;
                    let reopened_bounds = reopened_probe.get().unwrap();
                    assert!(
                        reopened_bounds.size.width >= px(280.)
                            && reopened_bounds.size.height > px(20.)
                            && reopened_bounds.left() >= px(0.)
                            && reopened_bounds.right() <= vp_w,
                        "reopened docked session.panel must be visible (vp_w={vp_w:?}): {reopened_bounds:?}"
                    );
                    Ok::<_, io::Error>(())
                }
                .await;
                let _ = send.send(checked);
                cx.update(|app| app.quit()).unwrap();
            })
            .detach();
        });
    result.recv().map_err(io::Error::other)?
}
