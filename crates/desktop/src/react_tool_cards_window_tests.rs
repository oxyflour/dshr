use std::{cell::Cell, fs, io, path::Path};

use dshr_agent_core::InteractiveSessions;
use gpui::{
    AnyWindowHandle, AppContext, Bounds, EntityInputHandler, Keystroke, WindowOptions, point, px,
    size,
};
use rok_ui::prelude::ActiveTheme;
use serde_json::{Value, json};

use super::{Conversation, Node, wait_for_main_window};
use crate::conversation::{
    TurnUpdate,
    code_highlights::CodeHighlights,
    react_host::{Geometry, hidden_window_size},
    session_cordis::{CordisPanelCommand, CordisRunMode},
};
use crate::ui_preferences::{Appearance, UiPreferences};

const SESSION: &str = "theme-window";
const TEXT: &str = "Cordis window typography fixture";
const CARD: &str = "tool:theme-run";
const NEIGHBOR: &str = "theme-neighbor";
const TITLE: &str = "Scoped Cordis title";
const FORM: &str = "Fixture form";
const NOTE: &str = "Fixture note";
const MEMO: &str = "Fixture memo";

fn write_fixture(home: &Path) -> io::Result<()> {
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    let fixture = home.join("cordis-theme-window.mjs");
    fs::write(
        &fixture,
        r#"
export const inject = ['dynamicCordisRunner'];
export function apply(ctx) {
  ctx.dynamicCordisRunner.define({
    sessionId: 'theme-window', plugin: { kind: 'new', idPrefix: 'theme' },
    name: 'Theme window', purpose: 'Isolated GPUI verification',
    code: {
      host: `
        let release;
        harness.handle('hold', () => new Promise(resolve => { release = resolve; }));
        harness.handle('release', () => { release?.(42); return null; });
        return { apply() {} };
      `,
      client: `styles.insert('.fixture-form { display:flex; align-items:flex-start; gap:12px; padding:8px; color:var(--fixture-color) } .fixture-note { width:170px } .fixture-memo { width:190px }');
      return { inject: ['slots', 'theme', 'timer'], apply(ctx) {
        const slot = 'tool.view.cordis';
        ctx.theme.overrideTokens('window-fixture', { '--fixture-color': { light: '#325e45', dark: '#9ee7b0' } });
        ctx.slots.inject(slot, () => ctx.slots.register({ name: slot, key: 'self',
          inject: owner => ({ owner }) }, function WindowFixture({ owner, sessionId, useSession, useSessionStatus, useProjection }) {
          const session = useSession(value => value);
          const status = useSessionStatus(value => value.get(sessionId));
          const title = useProjection('title');
          const [theme, setTheme] = React.useState(() => ctx.theme.getTheme());
          const [result, setResult] = React.useState('ready');
          const [note, setNote] = React.useState('seed controlled');
          const [submitted, setSubmitted] = React.useState('');
          const [timer, setTimer] = React.useState(false);
          React.useEffect(() => ctx.on('theme/change', setTheme), []);
          React.useEffect(() => { void ctx.timeout(20).then(() => setTimer(true)); }, []);
          const hold = async () => { setResult('waiting'); setResult(await host.call('hold')); };
          const update = () => {
            ctx.theme.setTheme(theme.active.colorScheme === 'dark' ? 'light' : 'dark');
            ctx.theme.setFontSize('text', 22);
          };
          const button = (label, action, text) => React.createElement('button',
            { 'aria-label': label, onClick: action }, text);
          return React.createElement('div', null,
            React.createElement('span', null, owner + ' ' + session.sessionId + ' ' + title + ' ' + status.running + ' ' + timer),
            React.createElement('div', { className: 'fixture-form', 'aria-label': 'Fixture form' },
              React.createElement('input', { className: 'fixture-note', 'aria-label': 'Fixture note', value: note,
                onChange: event => { if (!event.target.value.startsWith('!')) setNote(event.target.value.toUpperCase()); },
                onKeyDown: event => { if (event.key === 'Enter') setSubmitted(event.target.value); } }),
              React.createElement('textarea', { className: 'fixture-memo', 'aria-label': 'Fixture memo', defaultValue: 'seed memo' })),
            React.createElement('span', null, 'Submitted ' + submitted),
            button('Hold fixture result', hold, 'Result ' + result),
            button('Apply fixture theme', update, 'Theme ' + theme.active.colorScheme + ' ' + theme.fontSizes.text),
            button('Replace fixture note', () => setNote('Client text from another control'), 'Replace note'),
            button('Release fixture result', () => { void host.call('release'); }, 'Release'));
        }));
      } } `,
    },
  });
}
"#,
    )?;
    let entry =
        url::Url::from_file_path(fixture).map_err(|_| io::Error::other("invalid fixture path"))?;
    fs::write(
        profile.join("cordis.patch.yml"),
        serde_json::to_vec(&json!([
            {"insert":[{"id":"cordis-theme-window-fixture","name":entry.as_str()}]},
        ]))?,
    )
}

fn button<'a>(view: &'a Conversation, label: &str) -> Option<&'a Node> {
    view.react_tool_cards
        .cards
        .get(CARD)?
        .tree
        .find(|node| node.label.as_deref() == Some(label))
}

fn shown(view: &Conversation, text: &str) -> bool {
    view.react_tool_cards.cards.get(CARD).is_some_and(|card| {
        card.tree
            .find(|node| node.text.as_deref() == Some(text))
            .is_some()
    })
}

fn assert_no_cef() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
    }
    let name = "libcef.dll\0".encode_utf16().collect::<Vec<_>>();
    assert!(
        unsafe { GetModuleHandleW(name.as_ptr()) }.is_null(),
        "CEF loaded in the GPUI process"
    );
}

#[test]
#[ignore = "uses locked plugin packages and an inactive Windows GPUI window"]
fn installed_main_window_applies_cordis_theme_and_keeps_the_running_card() -> io::Result<()> {
    crate::compatibility_host::desktop_installation()?;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("desktop");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace)?;
    write_fixture(&home)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    for id in [SESSION, NEIGHBOR] {
        store.save_draft(&workspace, id)?;
    }
    store.rename(&workspace, SESSION, TITLE, 160)?;
    store.rename(&workspace, NEIGHBOR, "Neighbor fixture", 160)?;
    let reopened = home.clone();
    let (completed, result) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            CodeHighlights::install(app);
            let (geometry, measured) = async_channel::unbounded();
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1180.), px(780.)));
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
                            let mut view = Conversation::with_location(Ok(home), Ok(workspace), cx);
                            view.main_window = Some(window.window_handle());
                            view.session = Ok(SESSION.to_owned());
                            view.agent_preset_locked = true;
                            view.ui_preferences.apply_theme(window.appearance(), cx);
                            view.react_tool_cards.markdown_probe =
                                Some((TEXT, Geometry::default(), geometry));
                            view.apply(TurnUpdate::Activity(json!({
                "type":"assistant/message", "seq":2, "data":{"turn":1, "step":1, "message":{
                    "content":[{"type":"text","text":TEXT}],
                }},
            })), cx);
                            view
                        })
                    },
                )
                .expect("open a hidden GPUI main window");
            let resize = window
                .update(app, |_, window, _| hidden_window_size(window, bounds.size))
                .unwrap();
            app.spawn(async move |cx| {
                let checked = async {
                    resize()?;
                    window
                        .update(cx, |this, _, cx| {
                            assert!(!this.embedded_sidebar.read(cx).started());
                        })
                        .unwrap();
                    assert_no_cef();
                    let height = Cell::new(0.);
                    let read_height = || {
                        while let Ok(frame) = measured.try_recv() {
                            height.set(frame["height"].as_f64().unwrap());
                        }
                        height.get()
                    };
                    wait_for_main_window(window, cx, "assistant Markdown layout", |this, _| {
                        this.react_tool_cards.client.worker.is_some() && read_height() > 0.
                    })
                    .await?;
                    let before_height = read_height();
                    let (before_dark, serial) = window
                        .update(cx, |this, _, cx| {
                            assert_eq!(this.ui_preferences.conversation_font_size, 14);
                            (
                                cx.theme().mode.is_dark(),
                                this.react_tool_cards.client.serial,
                            )
                        })
                        .unwrap();
                    let inventory = async |cx: &mut gpui::AsyncApp| {
                        window
                            .update(cx, |this, _, cx| {
                                this.request_cordis_inventory(SESSION.into(), cx)
                            })
                            .map_err(io::Error::other)?
                            .ok_or_else(|| io::Error::other("no Cordis Host"))?
                            .await
                            .ok_or_else(|| io::Error::other("missing Cordis inventory"))
                    };
                    let initial = inventory(cx).await?;
                    let definition = &initial["value"][0];
                    let fixture_error =
                        || io::Error::other(format!("missing theme fixture definition: {initial}"));
                    let plugin = definition["pluginId"]
                        .as_str()
                        .ok_or_else(fixture_error)?
                        .to_owned();
                    let package = definition["packages"][0]["packageId"]
                        .as_str()
                        .ok_or_else(fixture_error)?
                        .to_owned();
                    let command = CordisPanelCommand::RunClient {
                        agent_id: SESSION.into(),
                        plugin_id: plugin.clone(),
                        package_id: package.clone(),
                        mode: CordisRunMode::Run,
                    };
                    let started = window
                        .update(cx, |this, _, cx| this.request_cordis_panel(command, cx))
                        .unwrap()
                        .expect("activate Cordis in the main window")
                        .await
                        .expect("Host activation");
                    assert_eq!(started["value"]["ok"], true, "{started}");
                    let active = inventory(cx).await?;
                    let run = active["value"][0]["activeRun"]["pluginRunId"]
                        .as_str()
                        .expect("active Cordis run");
                    let args =
                        json!({"pluginId":plugin,"packageId":package,"mode":"run"}).to_string();
                    window
                        .update(cx, |this, _, cx| {
                            this.apply(TurnUpdate::Activity(json!({
                        "type":"tool/call","seq":3,"data":{"turn":1,"step":1,"callId":"theme-run",
                            "name":"cordis_run","arguments":args},
                    })), cx);
                            this.apply(TurnUpdate::Activity(json!({
                        "type":"tool/result","seq":4,"data":{"turn":1,"step":1,
                            "message":{"toolCallId":"theme-run","content":[]},
                            "meta":{"pluginId":plugin,"packageId":package,"pluginRunId":run}},
                    })), cx);
                        })
                        .unwrap();

                    let scoped = format!("{SESSION} {SESSION} {TITLE} false true");
                    wait_for_main_window(
                        window,
                        cx,
                        "original Cordis runtime card, timer and scoped projection",
                        |this, _| shown(this, "Result ready") && shown(this, &scoped),
                    )
                    .await?;
                    let (areas, note_id, memo_id) = window
                        .update(cx, |this, _, cx| {
                            let areas = [FORM, NOTE, MEMO].map(|label| {
                                let id = button(this, label).expect("business form node").id;
                                this.react_tool_cards
                                    .layout_probes
                                    .entry(id)
                                    .or_default()
                                    .clone()
                            });
                            cx.notify();
                            (
                                areas,
                                button(this, NOTE).unwrap().id,
                                button(this, MEMO).unwrap().id,
                            )
                        })
                        .unwrap();
                    wait_for_main_window(
                        window,
                        cx,
                        "laid-out native Cordis input and textarea",
                        |_, _| {
                            areas.iter().all(|probe| {
                                probe.get().is_some_and(|rect| rect.size.height > px(0.))
                            })
                        },
                    )
                    .await?;
                    let [form, note, memo] = areas.map(|probe| probe.get().unwrap());
                    assert!(
                        note.left() >= form.left() + px(7.)
                            && memo.right() <= form.right() - px(7.)
                    );
                    assert!(
                        (memo.left() - note.right() - px(12.)).abs() <= px(1.),
                        "{note:?} {memo:?}"
                    );
                    assert!(
                        (note.size.width - px(170.)).abs() <= px(1.)
                            && (memo.size.width - px(190.)).abs() <= px(1.)
                    );
                    let note_state = window
                        .update(cx, |this, window, cx| {
                            let inputs = &this.react_tool_cards.cards[CARD].inputs;
                            let note = inputs[&note_id].field.state.clone();
                            window.focus(note.read(cx).focus_handle_ref());
                            let original_paint = if before_dark { 0x9ee7b0ff } else { 0x325e45ff };
                            assert_eq!(
                                button(this, FORM).unwrap().style.color,
                                Some(original_paint)
                            );
                            note.update(cx, |input, cx| input.set_text("first draft", cx));
                            note.update(cx, |input, cx| input.set_text("mixed case", cx));
                            inputs[&memo_id]
                                .field
                                .state
                                .update(cx, |input, cx| input.set_text("自由备注", cx));
                            note
                        })
                        .unwrap();
                    let text_input = |this: &Conversation, label: &str, value: &str| {
                        button(this, label)
                            .and_then(|node| node.input.as_ref())
                            .is_some_and(|input| input.value == value)
                    };
                    wait_for_main_window(
                        window,
                        cx,
                        "Cordis controlled and uncontrolled edits",
                        |this, _| {
                            text_input(this, NOTE, "MIXED CASE")
                                && text_input(this, MEMO, "自由备注")
                        },
                    )
                    .await?;
                    window
                        .update(cx, |_, _, cx| {
                            assert_eq!(note_state.read(cx).text().as_ref(), "MIXED CASE");
                            note_state.update(cx, |input, cx| input.set_text("!declined", cx));
                        })
                        .unwrap();
                    let handle: AnyWindowHandle = window.into();
                    let expected_note = |cx: &mut gpui::AsyncApp| {
                        handle
                            .update(cx, |_, window, app| {
                                window.refresh();
                                window.draw(app).clear();
                                note_state.read(app).text().as_ref() == "MIXED CASE"
                            })
                            .unwrap()
                    };
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
                    while !expected_note(cx) {
                        if std::time::Instant::now() >= deadline {
                            return Err(io::Error::other("Cordis rejected edit was not restored"));
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(30))
                            .await;
                    }
                    let key = |cx: &mut gpui::AsyncApp, name: &str| {
                        handle
                            .update(cx, |_, window, app| {
                                window.dispatch_keystroke(Keystroke::parse(name).unwrap(), app);
                            })
                            .unwrap()
                    };
                    key(cx, "x");
                    wait_for_main_window(
                        window,
                        cx,
                        "a keystroke updating the focused Cordis text field",
                        |this, _| text_input(this, NOTE, "MIXED CASEX"),
                    )
                    .await?;
                    key(cx, "enter");
                    wait_for_main_window(
                        window,
                        cx,
                        "Enter reaching the Cordis text field",
                        |this, _| shown(this, "Submitted MIXED CASEX"),
                    )
                    .await?;
                    let mark = |cx: &mut gpui::AsyncApp, candidate: &str| {
                        window
                            .update(cx, |_, window, cx| {
                                note_state.update(cx, |input, cx| {
                                    let end = candidate.encode_utf16().count();
                                    input.replace_and_mark_text_in_range(
                                        None,
                                        candidate,
                                        Some(end..end),
                                        window,
                                        cx,
                                    );
                                });
                            })
                            .unwrap()
                    };
                    mark(cx, "nihao");
                    key(cx, "enter");
                    key(cx, "ctrl-/");
                    let click = |cx: &mut gpui::AsyncApp, label: &str| {
                        window
                            .update(cx, |this, _, _| {
                                let id = button(this, label).expect("original business button").id;
                                this.react_tool_cards.card_event(id, "click", Value::Null);
                                id
                            })
                            .unwrap()
                    };
                    let hold = click(cx, "Hold fixture result");
                    wait_for_main_window(window, cx, "in-flight Cordis request", |this, _| {
                        shown(this, "Result waiting")
                    })
                    .await?;
                    click(cx, "Apply fixture theme");
                    let expected = if before_dark {
                        Appearance::Light
                    } else {
                        Appearance::Dark
                    };
                    let expected_text = if before_dark {
                        "Theme light 22"
                    } else {
                        "Theme dark 22"
                    };
                    wait_for_main_window(
                        window,
                        cx,
                        "enlarged Markdown and updated Cordis settings",
                        |this, _| {
                            let new_height = read_height();
                            this.ui_preferences.appearance == expected
                                && this.ui_preferences.conversation_font_size == 22
                                && shown(this, expected_text)
                                && new_height >= before_height * 1.25
                        },
                    )
                    .await?;
                    let rendered = window
                        .update(cx, |this, _, cx| -> io::Result<_> {
                            assert_eq!(cx.theme().mode.is_dark(), !before_dark);
                            assert_eq!(this.react_tool_cards.client.serial, serial);
                            assert_eq!(button(this, "Hold fixture result").unwrap().id, hold);
                            assert!(shown(this, "Result waiting"));
                            let changed_paint = if before_dark { 0x325e45ff } else { 0x9ee7b0ff };
                            assert_eq!(
                                button(this, FORM).unwrap().style.color,
                                Some(changed_paint)
                            );
                            assert_eq!(
                                this.react_tool_cards.cards[CARD].inputs[&note_id]
                                    .field
                                    .state,
                                note_state
                            );
                            if !text_input(this, NOTE, "MIXED CASEX")
                                || !shown(this, "Submitted MIXED CASEX")
                            {
                                return Err(io::Error::other(
                                    "preedit reached the original Client",
                                ));
                            }
                            Ok(this.ui_preferences)
                        })
                        .unwrap()?;
                    assert_eq!(UiPreferences::load(&reopened)?, rendered);
                    click(cx, "Replace fixture note");
                    wait_for_main_window(
                        window,
                        cx,
                        "a new controlled value arriving during composition",
                        |this, _| text_input(this, NOTE, "Client text from another control"),
                    )
                    .await?;
                    window
                        .update(cx, |_, window, cx| {
                            note_state.update(cx, |input, cx| -> io::Result<()> {
                                if input.text().as_ref() != "MIXED CASEXnihao"
                                    || input.marked_text_range(window, cx) != Some(11..16)
                                    || !input.focus_handle_ref().is_focused(window)
                                {
                                    return Err(io::Error::other(
                                        "the marked text or focus changed before commit",
                                    ));
                                }
                                input.replace_text_in_range(None, "你好", window, cx);
                                Ok(())
                            })
                        })
                        .unwrap()?;
                    wait_for_main_window(
                        window,
                        cx,
                        "committed Chinese text reaching the original Client",
                        |this, _| text_input(this, NOTE, "MIXED CASEX你好"),
                    )
                    .await?;
                    mark(cx, "shi");
                    window
                        .update(cx, |_, window, cx| {
                            note_state.update(cx, |input, cx| {
                                input.replace_text_in_range(None, "", window, cx)
                            });
                        })
                        .unwrap();
                    click(cx, "Release fixture result");
                    wait_for_main_window(
                        window,
                        cx,
                        "the same card settling its Host request",
                        |this, _| {
                            text_input(this, NOTE, "MIXED CASEX你好")
                                && shown(this, "Result 42")
                                && button(this, "Hold fixture result")
                                    .is_some_and(|node| node.id == hold)
                        },
                    )
                    .await?;
                    window
                        .update(cx, |this, _, cx| {
                            this.open_session(
                                this.workspace.as_ref().unwrap().clone(),
                                NEIGHBOR.into(),
                                cx,
                            )
                        })
                        .unwrap();
                    wait_for_main_window(
                        window,
                        cx,
                        "the former Cordis view releasing its inputs on session switch",
                        |this, _| {
                            this.session.as_deref().ok() == Some(NEIGHBOR)
                                && !this.react_tool_cards.cards.contains_key(CARD)
                                && this.react_tool_cards.client.serial > serial
                        },
                    )
                    .await?;
                    window
                        .update(cx, |_, _, cx| {
                            note_state.update(cx, |input, cx| input.set_text("late input in A", cx))
                        })
                        .unwrap();
                    assert!(
                        window
                            .update(cx, |this, _, _| !shown(this, "Submitted late input in A"))
                            .unwrap()
                    );
                    window
                        .update(cx, |this, _, cx| {
                            assert!(!this.embedded_sidebar.read(cx).started());
                        })
                        .unwrap();
                    assert_no_cef();
                    eprintln!(
                        "GPUI assistant paragraph: {before_height:.1}px at 14px, {:.1}px at 22px",
                        read_height()
                    );
                    Ok::<_, io::Error>(())
                }
                .await;
                let _ = completed.send(checked);
                cx.update(|app| app.quit()).unwrap();
            })
            .detach();
        });
    result.recv().map_err(io::Error::other)?
}
