#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod child_turns;
#[cfg(windows)]
mod compat_question_drafts;
#[cfg(windows)]
mod compatibility_host;
#[cfg(windows)]
mod compatibility_journal;
#[cfg(windows)]
mod compatibility_turns;
#[cfg(windows)]
mod conversation;
#[cfg(windows)]
mod delegation_preferences;
#[cfg(windows)]
mod desktop_instance;
#[cfg(windows)]
mod file_preview;
mod input_catalog;
#[cfg(windows)]
mod libnode_cef_probe;
#[cfg(windows)]
mod mcp;
#[cfg(windows)]
mod model_preferences;
#[cfg(windows)]
mod permission_probe;
#[cfg(windows)]
mod react_archive;
mod schedule_worker;
#[cfg(windows)]
mod sidebar_browser;
#[cfg(all(windows, test))]
mod sidebar_host;
#[cfg(windows)]
mod stock_turn;
#[cfg(windows)]
mod ui_preferences;
#[cfg(windows)]
mod web_compat;
#[cfg(windows)]
mod workspace_state;

use gpui::{
    App, Application, Bounds, Context, Entity, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use rok_ui::prelude::{ActiveTheme, AppRoot, Assets, Button, InputEvent, InputState, Textarea};

struct DesktopAssets;
const HOSTED_ICON_ASSET_PREFIX: &str = "dsh/input-icon/";

impl gpui::AssetSource for DesktopAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(svg) = path.strip_prefix(HOSTED_ICON_ASSET_PREFIX) {
            return Ok(Some(std::borrow::Cow::Owned(svg.as_bytes().to_vec())));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Assets.list(path)
    }
}

struct Desktop {
    composer: Entity<InputState>,
    committed: Option<SharedString>,
    _submit: Subscription,
}

impl Desktop {
    fn new(cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            InputState::new(cx)
                .with_multiline(true)
                .with_placeholder("输入文本以验证组字、候选和提交")
        });
        let submit = cx.subscribe(&composer, |this, _, event, cx| {
            if matches!(event, InputEvent::Submitted(_)) {
                this.submit(cx);
            }
        });
        Self {
            composer,
            committed: None,
            _submit: submit,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().clone();
        if text.trim().is_empty() {
            return;
        }
        self.committed = Some(text);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        AppRoot::new().child(
            div()
                .size_full()
                .bg(colors.background)
                .text_color(colors.foreground)
                .flex()
                .flex_col()
                .gap_3()
                .p_6()
                .child(div().text_lg().child("会话输入验证"))
                .child(
                    div()
                        .id("committed-text")
                        .flex_1()
                        .overflow_y_scroll()
                        .children(self.committed.iter().cloned()),
                )
                .child(Textarea::new(&self.composer))
                .child(
                    div().flex().justify_end().child(
                        Button::new("submit-composer")
                            .label("提交文本")
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    ),
                ),
        )
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let flag = first.as_deref().and_then(std::ffi::OsStr::to_str);
    // Explorer must not allocate a console on a normal desktop launch. A CLI
    // invocation can reuse its caller's console, including redirected stdio.
    if first.is_some()
        && !flag.is_some_and(|arg| arg.starts_with("--type=") || arg == "--internal-node-worker")
    {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: the documented parent sentinel takes no pointers. No parent
        // console is normal for GUI launches and callers using only pipes.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    if !flag.is_some_and(|arg| arg.starts_with("--type=") || arg == "--internal-node-worker")
        && let Ok(exe) = std::env::current_exe()
    {
        dshr_plugin_host::register_embedded_node_worker(exe);
    }
    let desktop_profile = match flag {
        Some("--profile") => args
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("desktop")),
        Some(flag) => flag
            .strip_prefix("--profile=")
            .is_some_and(|name| name.eq_ignore_ascii_case("desktop")),
        None => false,
    };
    match flag {
        // CEF puts its process type at the front of the child command line.
        // Leave a literal --type= argument in a CLI task to the CLI parser.
        Some(flag) if flag.starts_with("--type=") => sidebar_browser::dispatch_helper(),
        Some("--compat-permission-probe") => probe_exit(permission_probe::run()),
        Some("--libnode-cef-probe") => {
            let reverse = args.next().is_some_and(|a| a == "reverse");
            probe_exit(libnode_cef_probe::run(reverse))
        }
        Some("--internal-node-worker") => {
            let mut worker_args = vec!["dshr-node".to_owned()];
            worker_args.extend(args.map(|a| a.to_string_lossy().into_owned()));
            let code = dshr_embedded_node::run_node_worker(&worker_args);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        #[cfg(test)]
        Some("--compat-window") => probe_exit(web_compat::run_probe()),
        _ if desktop_profile
            && args
                .next()
                .is_some_and(|arg| arg == "--help" || arg == "-h") =>
        {
            println!("Usage: dshr --profile desktop\n       dshr");
            ExitCode::SUCCESS
        }
        _ if desktop_profile || first.is_none() => probe_exit(desktop_instance::run()),
        Some("--input-probe") => {
            run_desktop(None);
            ExitCode::SUCCESS
        }
        _ => dshr_agent_core::run_cli(),
    }
}

#[cfg(windows)]
fn probe_exit(result: std::io::Result<()>) -> std::process::ExitCode {
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dshr: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {
    run_desktop();
}

fn desktop_application() -> Application {
    #[cfg(windows)]
    let application = {
        // GPUI 0.2.2 places its DirectComposition target above child HWNDs.
        // Select its DirectX HWND swap chain so the embedded CEF window is visible.
        const DISABLE_DIRECT_COMPOSITION: &str = "GPUI_DISABLE_DIRECT_COMPOSITION";
        let previous = std::env::var_os(DISABLE_DIRECT_COMPOSITION);
        // SAFETY: Windows supports process environment changes from any thread.
        unsafe { std::env::set_var(DISABLE_DIRECT_COMPOSITION, "1") };
        let application = Application::new();
        // GPUI reads the switch synchronously and stores it in its platform.
        unsafe {
            if let Some(previous) = previous {
                std::env::set_var(DISABLE_DIRECT_COMPOSITION, previous);
            } else {
                std::env::remove_var(DISABLE_DIRECT_COMPOSITION);
            }
        }
        application
    };
    #[cfg(not(windows))]
    let application = Application::new();
    application
}

fn run_desktop(#[cfg(windows)] primary: Option<desktop_instance::WindowKey>) {
    desktop_application()
        .with_assets(DesktopAssets)
        .run(move |app: &mut App| {
            rok_ui::init(app);
            #[cfg(windows)]
            conversation::bind_composer_keys(app);
            let window_size = size(px(1280.), px(820.));
            #[cfg(all(windows, feature = "render-probe"))]
            let window_size = if std::env::var_os("DSHR_RENDER_PROBE_CONFIG").is_some() {
                size(px(1600.), px(1000.))
            } else {
                window_size
            };
            let bounds = Bounds::centered(None, window_size, app);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(520.), px(600.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("DeepSeek Harness".into()),
                    appears_transparent: true,
                    ..TitlebarOptions::default()
                }),
                ..WindowOptions::default()
            };
            #[cfg(windows)]
            if let Some(primary) = primary {
                app.open_window(options, move |window, app| {
                    let view = conversation::Conversation::open(window, app);
                    desktop_instance::publish(window, &primary)
                        .expect("publish primary desktop window");
                    view
                })
                .expect("open DSHR conversation window");
                app.activate(true);
                return;
            }
            app.open_window(options, |_, app| app.new(Desktop::new))
                .expect("open DSHR desktop window");
            app.activate(true);
        });
}
