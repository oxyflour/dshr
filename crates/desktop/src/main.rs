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
    App, Application, Bounds, SharedString, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use rok_ui::prelude::Assets;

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

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let flag = first.as_deref().and_then(std::ffi::OsStr::to_str);
    // Explorer must not allocate a console on a normal desktop launch. A CLI
    // invocation can reuse its caller's console, including redirected stdio.
    if first.is_some() && !flag.is_some_and(|arg| arg == "--internal-node-worker") {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: the documented parent sentinel takes no pointers. No parent
        // console is normal for GUI launches and callers using only pipes.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    if !flag.is_some_and(|arg| arg == "--internal-node-worker")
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
        Some("--compat-permission-probe") => probe_exit(permission_probe::run()),
        Some("--internal-node-worker") => {
            let mut rest: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
            let mut worker_args = vec!["dshr-node".to_owned()];
            if rest.first().is_some_and(|a| a == "--dshr-asar-preload") {
                rest.remove(0);
                use base64::Engine as _;
                let encoded = base64::engine::general_purpose::STANDARD
                    .encode(dshr_plugin_host::ASAR_VFS_SOURCE.as_bytes());
                worker_args.push("--import".to_owned());
                worker_args.push(format!("data:text/javascript;base64,{encoded}"));
            }
            worker_args.extend(rest);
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
        // Select its DirectX HWND swap chain so the embedded WebView2 child window is visible.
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

#[cfg(all(windows, not(test)))]
fn install_panic_hook() {
    use std::{fs::OpenOptions, io::Write};
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        prev(info);
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic payload");
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let bt = std::backtrace::Backtrace::force_capture();
        let entry = format!(
            "=== DSHR PANIC ts={ts} thread={thread_name} location={location} ===\n{payload}\n{bt}\n"
        );
        let primary = conversation::data_home().map(|dir| dir.join("crash.log"));
        let written = primary
            .ok()
            .and_then(|path| {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                OpenOptions::new().create(true).append(true).open(path).ok()
            })
            .or_else(|| {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::env::temp_dir().join("dshr-crash.log"))
                    .ok()
            });
        if let Some(mut file) = written {
            let _ = file.write_all(entry.as_bytes());
        }
    }));
}

#[cfg(windows)]
fn run_desktop(primary: desktop_instance::WindowKey) {
    #[cfg(not(test))]
    install_panic_hook();
    desktop_application()
        .with_assets(DesktopAssets)
        .run(move |app: &mut App| {
            rok_ui::init(app);
            conversation::bind_composer_keys(app);
            let window_size = size(px(1280.), px(820.));
            #[cfg(feature = "render-probe")]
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
            app.open_window(options, move |window, app| {
                let view = conversation::Conversation::open(window, app);
                desktop_instance::publish(window, &primary)
                    .expect("publish primary desktop window");
                view
            })
            .expect("open DSHR conversation window");
            app.activate(true);
        });
}
