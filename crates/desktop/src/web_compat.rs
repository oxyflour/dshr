use std::io::{self, BufRead, Read};

use gpui::{App, AppContext, Application, Bounds, WindowBounds, WindowOptions, px, size};
use url::Url;

#[path = "sidebar_webview.rs"]
pub(super) mod sidebar;
pub(super) use sidebar::{SidebarChrome, SidebarTab, SidebarWebView};

pub(super) fn host_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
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
    let profile = tempfile::tempdir()?;
    Application::new().run(move |app: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.), px(760.)), app);
        app.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, app| {
                window.set_window_title("DSHR · 插件兼容验证");
                let view = app.new(|_| SidebarWebView::probe(url, profile.path().to_owned()));
                let state = view.clone();
                window.on_window_should_close(app, move |window, app| {
                    if let Some(finished) = state.update(app, |view, cx| view.shutdown(cx)) {
                        window
                            .spawn(app, async move |cx| {
                                let _ = finished.recv().await;
                                let _ = cx.update(|window, app| {
                                    window.remove_window();
                                    app.quit();
                                });
                            })
                            .detach();
                        false
                    } else {
                        true
                    }
                });
                view
            },
        )
        .expect("open plugin compatibility probe");
        app.activate(true);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidebar::ScheduleNavigation;

    fn schedule_navigation_command(body: &str) -> Option<ScheduleNavigation> {
        let command: ScheduleNavigation = serde_json::from_str(body).ok()?;
        command.valid().then_some(command)
    }

    fn allow_navigation(origin: &url::Origin, raw: &str) -> bool {
        host_url(raw).is_some_and(|url| url.origin() == *origin)
    }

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
