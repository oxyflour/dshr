use super::*;
use gpui::{AppContext, Render, WindowOptions};

#[derive(Deserialize)]
struct Probe {
    id: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[derive(Deserialize)]
struct Sample {
    surface: String,
    viewport: [u32; 2],
    width: f32,
    dark: bool,
    tree: Node,
    probes: Vec<Probe>,
}

struct Scene {
    owner: Entity<Conversation>,
    sample: Option<Sample>,
    markers: HashMap<u32, ScrollHandle>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut content = div().flex().flex_col();
        if let Some(sample) = &self.sample {
            let surface = Surface {
                namespace: "parity",
                show_portals: true,
                inline_text: false,
                markdown: None,
                present: &|node| Presentation {
                    bounds_probe: self.markers.get(&node.id),
                    ..Default::default()
                },
                on_event: Rc::new(|_, _, _, _, _| {}),
            };
            content = sample.tree.sized_container(content, sample.width)
                .child(surface.render_on(&sample.tree, &self.owner, cx));
        }
        content
    }
}

#[test]
#[ignore = "uses the locked DSH installation, headless Chrome and a hidden GPUI window"]
fn installed_react_host_matches_original_layout() -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/compat/react-host-parity.mjs"))
        .creation_flags(0x08000000)
        .output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let samples: Vec<Sample> = serde_json::from_slice(&output.stdout)?;
    let surfaces = [
        "goal", "attachments", "slash", "reference", "sidebar", "permission",
        "skill", "jobs", "settings", "plugins", "sessions",
        "model", "approval", "questions", "todos", "queue",
    ];
    let sizes = [[960, 640], [720, 560]];
    assert_eq!(samples.len(), surfaces.len() * 2 * sizes.len());
    for viewport in sizes {
        for surface in surfaces {
            for dark in [false, true] {
                assert!(samples.iter().any(|sample| sample.surface == surface && sample.dark == dark
                    && sample.viewport == viewport && !sample.probes.is_empty()));
            }
        }
    }
    let profile = tempfile::tempdir()?;
    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new().with_assets(rok_ui::prelude::Assets).run(move |app| {
        rok_ui::init(app);
        let bounds = Bounds::new(point(px(24.), px(24.)), size(px(960.), px(640.)));
        let scene = app.open_window(WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            show: false, focus: false, ..Default::default()
        }, |_, app| {
            let owner = app.new(|cx| Conversation::with_location(
                Ok(profile.path().join("home")), Ok(profile.path().to_owned()), cx,
            ));
            app.new(|_| Scene { owner, sample: None, markers: HashMap::new() })
        }).unwrap();
        let handle: gpui::AnyWindowHandle = scene.into();
        app.spawn(async move |cx| {
            let mut mismatches = Vec::new();
            let mut previous = None;
            for sample in samples {
                if previous != Some(sample.viewport) {
                    let [width, height] = sample.viewport;
                    let resize = handle.update(cx, |_, window, _| {
                        hidden_window_size(window, size(px(width as f32), px(height as f32)))
                    }).unwrap();
                    resize().unwrap();
                    previous = Some(sample.viewport);
                }
                cx.update(|app| {
                    if app.theme().mode.is_dark() != sample.dark { rok_ui::prelude::Theme::toggle_mode(app); }
                    scene.update(app, |view, _, cx| {
                        view.markers = sample.probes.iter().map(|p| (p.id, ScrollHandle::new())).collect();
                        view.sample = Some(sample);
                        cx.notify();
                    }).unwrap();
                    handle.update(app, |_, window, app| {
                        assert!(!window.is_window_active());
                        window.draw(app).clear();
                    }).unwrap();
                    scene.update(app, |view, _, _| {
                        let sample = view.sample.as_ref().unwrap();
                        let root = &sample.probes[0];
                        let origin = view.markers[&root.id].bounds().origin;
                        for p in &sample.probes {
                            let rect = view.markers[&p.id].bounds();
                            let offset = rect.origin - origin;
                            for (name, actual, expected) in [
                                ("width", rect.size.width, p.width), ("height", rect.size.height, p.height),
                                ("x", offset.x, p.x - root.x), ("y", offset.y, p.y - root.y),
                            ] {
                                if (f32::from(actual) - expected).abs() > 1. {
                                    mismatches.push(format!("{} {:?} dark={} id={} {name}: {actual:?} vs {expected}",
                                        sample.surface, sample.viewport, sample.dark, p.id));
                                }
                            }
                        }
                    }).unwrap();
                }).unwrap();
            }
            cx.update(|app| {
                send.send(mismatches).unwrap();
                app.quit();
            }).unwrap();
        }).detach();
    });
    let mismatches = received.recv().unwrap();
    assert!(mismatches.is_empty(), "{mismatches:?}");
    Ok(())
}
