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
                omit_native_slot: None,
                markdown: None,
                present: &|node| Presentation {
                    bounds_probe: self.markers.get(&node.id),
                    ..Default::default()
                },
                on_event: Rc::new(|_, _, _, _, _| {}),
            };
            content = sample
                .tree
                .sized_container(content, sample.width)
                .child(surface.render_on(&sample.tree, &self.owner, cx));
        }
        content
    }
}

#[test]
#[ignore = "uses the locked DSH installation, headless Chrome and a hidden GPUI window"]
fn installed_desktop_parity_pilot() -> io::Result<()> {
    let start = std::time::Instant::now();
    let (mut pilot, errors, measurements) = render_samples(None)?;
    pilot["totalMs"] = json!(start.elapsed().as_millis());
    pilot["components"] = json!(measurements);
    pilot["geometryErrors"] = json!(errors);
    pilot["wholeWindow"] = json!("UNVERIFIED");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/desktop-parity");
    fs::create_dir_all(&dir)?;
    let mut report = tempfile::Builder::new()
        .prefix("pilot-")
        .suffix(".json")
        .tempfile_in(dir)?;
    report.write_all(&serde_json::to_vec_pretty(&pilot)?)?;
    let (_, path) = report.keep()?;
    eprintln!(
        "Desktop parity {:?} ms, report {}",
        start.elapsed().as_millis(),
        path.display()
    );
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

fn pilot_reference(scale: f32, bytes: &[u8]) -> io::Result<(Value, Vec<Sample>)> {
    #[derive(Deserialize)]
    struct Pilot {
        pilot: Value,
        samples: Vec<Sample>,
    }
    let Pilot { pilot, samples } = serde_json::from_slice(bytes)?;
    assert_eq!(pilot["browserScale"], json!(scale));
    assert_eq!(samples.len(), 3);
    for (sample, name) in samples.iter().zip(["sidebar", "slash", "permission"]) {
        assert_eq!(sample.surface, name);
        assert_eq!(sample.viewport, [960, 640]);
        assert!(!sample.dark && sample.probes.len() >= 2);
    }
    Ok((pilot, samples))
}

fn collect_reference(script: &str, scale: Option<f32>) -> io::Result<Vec<u8>> {
    use std::os::windows::process::CommandExt;
    let mut child = std::process::Command::new("node")
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("compat")
                .join(script),
        )
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(scale) = scale {
        write!(child.stdin.take().unwrap(), "{scale}")?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(output.stdout)
}

#[test]
#[ignore = "uses the locked DSH installation, headless Chrome and a hidden GPUI window"]
fn installed_react_host_matches_original_layout() -> io::Result<()> {
    let samples: Vec<Sample> =
        serde_json::from_slice(&collect_reference("react-host-parity.mjs", None)?)?;
    let surfaces = [
        "goal",
        "attachments",
        "slash",
        "reference",
        "sidebar",
        "permission",
        "skill",
        "jobs",
        "settings",
        "plugins",
        "sessions",
        "model",
        "approval",
        "questions",
        "todos",
        "queue",
    ];
    let sizes = [[960, 640], [720, 560]];
    assert_eq!(samples.len(), surfaces.len() * 2 * sizes.len());
    for viewport in sizes {
        for surface in surfaces {
            for dark in [false, true] {
                assert!(samples.iter().any(|sample| sample.surface == surface
                    && sample.dark == dark
                    && sample.viewport == viewport
                    && !sample.probes.is_empty()));
            }
        }
    }
    let (_, errors, _) = render_samples(Some(samples))?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

fn outside_tolerance(actual: f32, expected: f32, scale: f32) -> bool {
    let delta = (actual - expected).abs() * scale;
    delta.is_nan() || delta > 1.
}

#[test]
fn parity_detects_displaced_control() {
    assert!(!outside_tolerance(31., 30., 1.));
    assert!(outside_tolerance(32., 30., 1.));
    assert!(outside_tolerance(31., 30., 1.75));
}

fn render_samples(samples: Option<Vec<Sample>>) -> io::Result<(Value, Vec<String>, Vec<Value>)> {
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
        let pilot = samples.is_none();
        let scale = handle.update(app, |_, window, _| window.scale_factor()).unwrap();
        app.spawn(async move |cx| {
            let (metadata, samples) = match samples {
                Some(samples) => (Value::Null, samples),
                None => {
                    // Keep the hidden window responsive during the one cold Worker launch.
                    let start = std::time::Instant::now();
                    let bytes = cx.background_executor().spawn(async move {
                        collect_reference("react-host-pilot.mjs", Some(scale))
                    }).await;
                    match bytes.and_then(|data| pilot_reference(scale, &data)) {
                        Ok((mut metadata, samples)) => {
                            metadata["referenceMs"] = json!(start.elapsed().as_millis());
                            (metadata, samples)
                        }
                        Err(error) => {
                            send.send(Err(error)).unwrap();
                            cx.update(|app| app.quit()).unwrap();
                            return;
                        }
                    }
                }
            };
            let mut mismatches = Vec::new();
            let mut measurements = Vec::new();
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
                    let scale = handle.update(app, |_, window, app| {
                        assert!(!window.is_window_active());
                        window.draw(app).clear();
                        window.scale_factor()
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
                                if pilot {
                                    measurements.push(json!({
                                        "surface": sample.surface, "id": p.id, "field": name,
                                        "original": expected, "gpui": f32::from(actual), "scale": scale,
                                    }));
                                }
                                if outside_tolerance(actual.into(), expected, if pilot { scale } else { 1. }) {
                                    mismatches.push(format!("{} {:?} dark={} id={} {name}: {actual:?} vs {expected}",
                                        sample.surface, sample.viewport, sample.dark, p.id));
                                }
                            }
                        }
                    }).unwrap();
                }).unwrap();
            }
            cx.update(|app| {
                send.send(Ok((metadata, mismatches, measurements))).unwrap();
                app.quit();
            }).unwrap();
        }).detach();
    });
    received.recv().map_err(io::Error::other)?
}
