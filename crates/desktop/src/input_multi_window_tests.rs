use super::*;

fn permission_open(view: &Conversation) -> bool {
    view.react_input
        .controls
        .trees
        .permission
        .as_ref()
        .is_some_and(|tree| tree.find(|node| node.portal).is_some())
}

#[test]
#[ignore = "requires the locked Windows Desktop archive and two hidden GPUI windows"]
fn installed_input_windows_isolate_menu_and_close() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspaces = ["left", "right"].map(|name| root.path().join(name));
    for path in &workspaces {
        fs::create_dir_all(path)?;
    }
    let (done, outcome) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1080.), px(740.)));
            let [left, right] = workspaces.map(|path| {
                app.open_window(
                    WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, app| {
                        app.new(|cx| {
                            let mut view =
                                Conversation::with_location(Ok(home.clone()), Ok(path), cx);
                            view.main_window = Some(window.window_handle());
                            view.refresh_sessions(true, cx);
                            view
                        })
                    },
                )
                .unwrap()
            });
            app.spawn(async move |cx| {
                let checked = async {
                    for window in [left, right] {
                        window
                            .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                            .unwrap()()?;
                        wait_for_main_window(window, cx, "live controls", |view, _| {
                            let trees = &view.react_input.controls.trees;
                            !view.loading
                                && view.react_input.ready
                                && trees.permission.is_some()
                                && trees.model.is_some()
                                && view.permission.is_some()
                        })
                        .await?;
                    }
                    click(left, cx, false, "").await?;
                    wait_for_main_window(left, cx, "left menu", |v, _| permission_open(v)).await?;
                    let before = right
                        .update(cx, |view, _, _| {
                            assert!(!permission_open(view));
                            view.permission.as_ref().unwrap().current_value.clone()
                        })
                        .unwrap();
                    click(right, cx, false, "").await?;
                    wait_for_main_window(right, cx, "right menu", |v, _| permission_open(v))
                        .await?;
                    left.update(cx, |view, window, _| {
                        assert!(permission_open(view));
                        window.remove_window();
                    })
                    .unwrap();
                    assert!(left.update(cx, |_, _, _| ()).is_err());
                    let (label, expected) = if before == "read-only" {
                        ("工作区内修改", "workspace-write")
                    } else {
                        ("仅可查看", "read-only")
                    };
                    click(right, cx, false, label).await?;
                    wait_for_main_window(right, cx, "surviving menu commit", |v, _| {
                        !permission_open(v)
                            && v.permission
                                .as_ref()
                                .is_some_and(|p| p.current_value == expected)
                    })
                    .await?;
                    click(right, cx, false, "").await?;
                    wait_for_main_window(right, cx, "surviving menu reopen", |v, _| {
                        permission_open(v)
                    })
                    .await?;
                    right
                        .update(cx, |view, _, _| {
                            assert_eq!(view.permission.as_ref().unwrap().current_value, expected);
                            assert!(view.react_input.client.error.is_none());
                            eprintln!("surviving window: {before} -> {expected}");
                        })
                        .unwrap();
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
