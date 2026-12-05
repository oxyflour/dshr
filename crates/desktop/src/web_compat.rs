use std::io::{self, BufRead, Read};
use std::sync::Arc;

use gpui::{
    App, Application, Bounds, Context, TitlebarOptions, Window, WindowAppearance, WindowBounds,
    WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use tempfile::TempDir;
use url::{Origin, Url};
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionResponse, WebContext, WebView, WebViewBuilder,
    raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle as RawHandle},
};

use crate::compat_question_drafts::CompatQuestionDrafts;
use crate::file_preview::SidebarRequest;

#[path = "sidebar_webview.rs"]
mod sidebar;
pub(super) use sidebar::{SidebarChrome, SidebarTab, SidebarWebView};

struct PluginScope {
    files: Arc<TempDir>,
    drafts: Option<CompatQuestionDrafts>,
    schedule_navigation: Option<async_channel::Sender<ScheduleNavigation>>,
}

struct WebViewParent(RawWindowHandle);

impl HasWindowHandle for WebViewParent {
    fn window_handle(&self) -> Result<RawHandle<'_>, HandleError> {
        // Wry copies the HWND before initializing WebView2. The mount task
        // obtains it from the live GPUI window on the same GUI thread.
        Ok(unsafe { RawHandle::borrow_raw(self.0) })
    }
}

pub(super) struct PluginView {
    pending: Option<(Url, Option<CompatQuestionDrafts>)>,
    schedule_navigation: Option<async_channel::Sender<ScheduleNavigation>>,
    webview: Result<Option<WebView>, String>,
    files: Option<Arc<TempDir>>,
    page_loaded: bool,
    sidebar_requests: Vec<SidebarRequest>,
}

impl PluginView {
    fn new(url: Url, scope: Option<PluginScope>) -> Self {
        let (files, drafts, schedule_navigation) = match scope {
            Some(scope) => (Some(scope.files), scope.drafts, scope.schedule_navigation),
            None => (None, None, None),
        };
        Self {
            pending: Some((url, drafts)),
            schedule_navigation,
            webview: Ok(None),
            files,
            page_loaded: false,
            sidebar_requests: Vec::new(),
        }
    }

    pub(super) fn open_sidebar_resource(&mut self, request: SidebarRequest) -> Result<(), String> {
        if let Err(error) = &self.webview {
            return Err(error.clone());
        }
        self.sidebar_requests.push(request);
        self.dispatch_sidebar_requests()
    }

    fn dispatch_sidebar_requests(&mut self) -> Result<(), String> {
        if !self.page_loaded || self.sidebar_requests.is_empty() {
            return Ok(());
        }
        let Ok(Some(webview)) = &self.webview else {
            return Ok(());
        };
        send_sidebar_requests(webview, &mut self.sidebar_requests)
    }

    fn mount_webview(
        &mut self,
        window: &Window,
        url: Url,
        drafts: Option<CompatQuestionDrafts>,
        cx: &mut Context<Self>,
    ) {
        let target = window.window_handle();
        let view = cx.weak_entity();
        let files = self.files.clone();
        let schedule_navigation = self.schedule_navigation.take();
        let (load, page_events) = async_channel::unbounded();
        let mut app = cx.to_async();
        cx.foreground_executor()
            .spawn(async move {
                let Ok(parent) = target.update(&mut app, |_, window, _| {
                    HasWindowHandle::window_handle(window)
                        .map(|handle| WebViewParent(handle.as_raw()))
                }) else {
                    return;
                };
                // WebView2 runs a nested Windows message pump during creation.
                // Release GPUI's app and window borrows before calling Wry.
                let webview = parent
                    .map_err(|error| error.to_string())
                    .and_then(|parent| {
                        build_webview(
                            &parent,
                            files.as_deref(),
                            url,
                            drafts,
                            schedule_navigation,
                            load,
                        )
                        .map_err(|error| error.to_string())
                    });
                if view
                    .update(&mut app, |this, cx| {
                        this.webview = webview.map(Some);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                while let Ok(loaded) = page_events.recv().await {
                    if view
                        .update(&mut app, |this, _| {
                            this.page_loaded = loaded;
                            if let Err(error) = this.dispatch_sidebar_requests() {
                                eprintln!(
                                    "dshr: cannot open the session sidebar resource: {error}"
                                );
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
    }
}

fn send_sidebar_requests(
    webview: &WebView,
    requests: &mut Vec<SidebarRequest>,
) -> Result<(), String> {
    if requests.is_empty() {
        return Ok(());
    }
    let queued = serde_json::to_string(requests).map_err(|error| error.to_string())?;
    webview
        .evaluate_script(&format!(
            "(globalThis.__DSHR_FILE_PREVIEWS__ ??= []).push(...{queued});\
             window.dispatchEvent(new Event('dshr:open-file-preview'));",
        ))
        .map_err(|error| error.to_string())?;
    requests.clear();
    Ok(())
}

fn restricted_builder(context: &mut WebContext) -> WebViewBuilder<'_> {
    WebViewBuilder::new_with_web_context(context)
        .with_incognito(true)
        .with_devtools(false)
        .with_general_autofill_enabled(false)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_permission_handler(|_| PermissionResponse::Deny)
}

fn build_webview(
    parent: &WebViewParent,
    files: Option<&TempDir>,
    url: Url,
    drafts: Option<CompatQuestionDrafts>,
    schedule_navigation: Option<async_channel::Sender<ScheduleNavigation>>,
    load: async_channel::Sender<bool>,
) -> wry::Result<WebView> {
    let origin = url.origin();
    let mut web_context = WebContext::new(files.map(|root| root.path().join("webview")));
    let navigation = origin.clone();
    let page_origin = origin.clone();
    let mut builder = restricted_builder(&mut web_context)
        .with_navigation_handler(move |candidate| allow_navigation(&navigation, &candidate))
        .with_on_page_load_handler(move |event, candidate| {
            if allow_navigation(&page_origin, &candidate) {
                let _ = load.try_send(matches!(event, PageLoadEvent::Finished));
            }
        })
        .with_url(url.to_string());
    if let Some(drafts) = &drafts {
        builder =
            builder.with_initialization_script(drafts.initialization(&origin).unwrap_or_default());
    }
    if drafts.is_some() || schedule_navigation.is_some() {
        builder = builder.with_ipc_handler(move |request| {
            if !allow_navigation(&origin, &request.uri().to_string()) {
                return;
            }
            if let Some(send) = &schedule_navigation
                && let Some(command) = schedule_navigation_command(request.body())
            {
                let _ = send.try_send(command);
            } else if let Some(drafts) = &drafts
                && let Err(error) = drafts.receive(request.body())
            {
                eprintln!("dshr: cannot save compatibility question draft: {error}");
            }
        });
    }
    builder.build(parent)
}

impl Render for PluginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((url, drafts)) = self.pending.take() {
            // WebView2 needs the parent to have presented its first surface.
            let view = cx.weak_entity();
            window.on_next_frame(move |window, app| {
                let _ = view.update(app, move |view, cx| {
                    view.mount_webview(window, url, drafts, cx);
                });
            });
            window.request_animation_frame();
        }
        let surface = div().size_full();
        if matches!(self.webview, Ok(Some(_))) {
            return surface;
        }
        let (background, foreground) = match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => (0x161616, 0xebebeb),
            WindowAppearance::Light | WindowAppearance::VibrantLight => (0xffffff, 0x171717),
        };
        let message = match &self.webview {
            Err(error) => format!("无法打开插件页面。{error}"),
            Ok(_) => "正在加载官方插件…".into(),
        };
        surface
            .bg(rgb(background))
            .text_color(rgb(foreground))
            .p_5()
            .child(message)
    }
}

pub(super) fn host_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn open_window(
    app: &mut App,
    url: Url,
    scope: Option<PluginScope>,
    title: &'static str,
    closed: impl Fn(&mut App) + 'static,
) -> gpui::Result<WindowHandle<PluginView>> {
    let bounds = Bounds::centered(None, size(px(1100.), px(760.)), app);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..TitlebarOptions::default()
        }),
        ..WindowOptions::default()
    };
    app.open_window(options, |window, app| {
        window.on_window_should_close(app, move |_, app| {
            closed(app);
            true
        });
        app.new(|_| PluginView::new(url, scope))
    })
}

pub(super) fn open_plugins_window(
    app: &mut App,
    url: Url,
    files: Arc<TempDir>,
    drafts: Option<CompatQuestionDrafts>,
    schedule_navigation: Option<async_channel::Sender<ScheduleNavigation>>,
    title: &'static str,
    closed: impl Fn(&mut App) + 'static,
) -> gpui::Result<WindowHandle<PluginView>> {
    open_window(
        app,
        url,
        Some(PluginScope {
            files,
            drafts,
            schedule_navigation,
        }),
        title,
        closed,
    )
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum ScheduleNavigation {
    OpenScheduledSession { session_id: String },
    StartScheduleConversation { prompt: String },
}

fn schedule_navigation_command(body: &str) -> Option<ScheduleNavigation> {
    if body.len() > 2048 {
        return None;
    }
    let command = serde_json::from_str(body).ok()?;
    let valid = match &command {
        ScheduleNavigation::OpenScheduledSession { session_id } => {
            !session_id.is_empty()
                && session_id.len() <= 256
                && !session_id.chars().any(char::is_control)
        }
        ScheduleNavigation::StartScheduleConversation { prompt } => {
            !prompt.trim().is_empty()
                && !prompt.chars().any(|character| {
                    character.is_control() && !matches!(character, '\n' | '\r' | '\t')
                })
        }
    };
    valid.then_some(command)
}

fn allow_navigation(origin: &Origin, raw: &str) -> bool {
    host_url(raw).is_some_and(|url| url.origin() == *origin)
}

pub(super) fn run_probe() -> io::Result<()> {
    let mut request = String::new();
    io::stdin().lock().take(16385).read_line(&mut request)?;
    let url = (request.len() <= 16384)
        .then(|| host_url(request.trim_end()))
        .flatten()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a local plugin host URL",
            )
        })?;
    Application::new().run(move |app: &mut App| {
        open_window(app, url, None, "DSHR · 插件兼容验证", |_| {})
            .expect("open plugin compatibility window");
        app.activate(true);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_navigation_admits_a_session_identity_without_location_arguments() {
        assert_eq!(
            schedule_navigation_command(
                r#"{"kind":"open-scheduled-session","sessionId":"session-known"}"#
            ),
            Some(ScheduleNavigation::OpenScheduledSession {
                session_id: "session-known".into(),
            }),
        );
        assert!(
            schedule_navigation_command(
                r#"{"kind":"open-scheduled-session","sessionId":"known","cwd":"somewhere"}"#
            )
            .is_none()
        );
        assert!(
            schedule_navigation_command(r#"{"kind":"open-scheduled-session","sessionId":""}"#)
                .is_none()
        );
        assert!(
            schedule_navigation_command(r#"{"kind":"question-draft","sessionId":"known"}"#)
                .is_none()
        );
    }

    #[test]
    fn schedule_creation_can_only_request_draft_text() {
        assert_eq!(
            schedule_navigation_command(
                r#"{"kind":"start-schedule-conversation","prompt":"请根据需求创建一个自动化任务。"}"#,
            ),
            Some(ScheduleNavigation::StartScheduleConversation {
                prompt: "请根据需求创建一个自动化任务。".into(),
            }),
        );
        for body in [
            r#"{"kind":"start-schedule-conversation","prompt":"text","submit":true}"#,
            r#"{"kind":"start-schedule-conversation","prompt":" "}"#,
            r#"{"kind":"start-schedule-conversation","prompt":"text\u0000"}"#,
        ] {
            assert_eq!(schedule_navigation_command(body), None);
        }
    }

    #[test]
    fn navigation_stays_on_the_selected_local_host() {
        let root = "http://127.0.0.1:48216";
        let origin = host_url(root).unwrap().origin();
        assert!(allow_navigation(
            &origin,
            &format!("{root}/session/example")
        ));
        for candidate in [
            "http://127.0.0.1:48217",
            "https://127.0.0.1:48216",
            "http://localhost:48216",
            "http://127.0.0.1",
            "http://127.0.0.1:48216@localhost:48216",
            "http://user@127.0.0.1:48216",
            "file:///C:/workspace/example",
            "data:text/html,example",
        ] {
            assert!(!allow_navigation(&origin, candidate));
        }
    }
}
