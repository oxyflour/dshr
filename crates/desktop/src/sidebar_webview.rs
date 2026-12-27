use std::{path::PathBuf, time::Duration};

use crate::sidebar_browser::{BrowserBounds, BrowserEvent, SidebarBrowser, physical_bounds};
use async_channel::Receiver;
use gpui::{Bounds, Context, Pixels, Window, canvas, div, prelude::*};
use raw_window_handle::HasWindowHandle;
use url::Url;

/// Unprivileged third-party documents only. No desktop commands are registered.
#[derive(Default)]
pub(crate) struct SidebarWebView {
    browser: Option<SidebarBrowser>,
    url: Option<Url>,
    profile: Option<PathBuf>,
    storage: Option<tempfile::TempDir>,
    bounds: Option<BrowserBounds>,
    mounting: bool,
    loaded: bool,
    nav_pending: bool,
    visible: bool,
    occluded: bool,
    closing: bool,
    error: Option<String>,
}

impl SidebarWebView {
    #[cfg(test)]
    pub(super) fn probe(url: Url, profile: PathBuf) -> Self {
        Self {
            url: Some(url),
            profile: Some(profile),
            visible: true,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn started(&self) -> bool {
        self.mounting || self.browser.is_some()
    }

    #[cfg(test)]
    pub(crate) fn last_bounds(&self) -> Option<BrowserBounds> {
        self.bounds
    }

    #[cfg(test)]
    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn error_text(&self) -> Option<String> {
        self.error.clone()
    }

    pub(crate) fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.nav_pending = false;
        self.error = Some(error);
        self.update_browser_visibility();
        cx.notify();
    }

    pub(crate) fn navigate(&mut self, url: Url, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        if !crate::web_compat::external(&url) {
            self.set_error("请输入有效的 HTTP 或 HTTPS 地址".into(), cx);
            return;
        }
        if self.profile.is_none() {
            match tempfile::tempdir() {
                Ok(dir) => {
                    self.profile = Some(dir.path().to_owned());
                    self.storage = Some(dir);
                }
                Err(error) => {
                    self.set_error(format!("无法创建浏览器临时目录：{error}"), cx);
                    return;
                }
            }
        }
        self.error = None;
        self.nav_pending = true;
        self.visible = true;
        if let Some(browser) = &self.browser
            && let Err(error) = browser.navigate(&url)
        {
            self.set_error(error.to_string(), cx);
            return;
        }
        self.url = Some(url);
        self.update_browser_visibility();
        cx.notify();
    }

    pub(crate) fn history(&mut self, direction: i8) {
        if let Some(browser) = &self.browser {
            self.nav_pending = true;
            match direction {
                -1 => browser.go_back(),
                1 => browser.go_forward(),
                _ => browser.reload(),
            }
        }
    }

    pub(crate) fn hide(&mut self, _restore_focus: bool) {
        self.visible = false;
        self.hide_browser();
    }

    fn hide_browser(&mut self) {
        if let Some(browser) = &mut self.browser {
            browser.set_visible(false);
        }
    }

    pub(crate) fn set_occluded(&mut self, occluded: bool) {
        if self.occluded != occluded {
            self.occluded = occluded;
            self.update_browser_visibility();
        }
    }

    fn update_browser_visibility(&mut self) {
        let visible = self.visible && !self.occluded && !self.closing && self.error.is_none();
        if let Some(browser) = &mut self.browser {
            browser.set_visible(visible);
        }
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = physical_bounds(bounds, window);
        self.bounds = Some(bounds);
        if !self.visible && !self.closing {
            self.visible = true;
            self.update_browser_visibility();
        }
        if let Some(browser) = &mut self.browser {
            browser.set_bounds(bounds);
        } else if !self.mounting && !self.closing && self.error.is_none() && self.url.is_some() {
            self.mounting = true;
            let view = cx.weak_entity();
            window.on_next_frame(move |window, app| {
                let _ = view.update(app, |this, cx| this.mount(window, cx));
            });
            window.request_animation_frame();
        }
    }

    fn mount(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(url), Some(bounds), Some(profile)) =
            (self.url.clone(), self.bounds, self.profile.clone())
        else {
            self.mounting = false;
            return;
        };
        if self.closing {
            self.mounting = false;
            return;
        }
        let window = Window::window_handle(window);
        let view = cx.weak_entity();
        let mut app = cx.to_async();
        cx.foreground_executor()
            .spawn(async move {
                let parent = window
                    .update(&mut app, |_, window, _| {
                        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
                    })
                    .map_err(|error| error.to_string())
                    .and_then(|parent| parent.map_err(|error| error.to_string()));
                let browser = match parent {
                    Ok(parent) => SidebarBrowser::start(parent, bounds, &url, &profile)
                        .await
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error),
                };
                let _ = view.update(&mut app, |this, cx| {
                    this.mounting = false;
                    match browser {
                        Ok((mut browser, events)) => {
                            if let Some(bounds) = this.bounds {
                                browser.set_bounds(bounds);
                            }
                            if this.closing {
                                browser.close();
                                drop(browser);
                                this.storage = None;
                            } else {
                                if let Some(next) = &this.url
                                    && *next != url
                                    && let Err(error) = browser.navigate(next)
                                {
                                    this.error = Some(error.to_string());
                                }
                                this.loaded = true;
                                this.browser = Some(browser);
                                this.update_browser_visibility();
                                cx.spawn(async move |view, cx| {
                                    while let Ok(event) = events.recv().await {
                                        let keep_running = view
                                            .update(cx, |this, cx| match event {
                                                BrowserEvent::NavigationSucceeded => {
                                                    if this.nav_pending {
                                                        this.nav_pending = false;
                                                        if this.error.is_some() {
                                                            this.error = None;
                                                            this.update_browser_visibility();
                                                            cx.notify();
                                                        }
                                                    }
                                                    !this.closing
                                                }
                                                BrowserEvent::NavigationBlocked(msg)
                                                | BrowserEvent::NavigationFailed(msg) => {
                                                    this.set_error(msg, cx);
                                                    !this.closing
                                                }
                                                BrowserEvent::ProcessFailed(msg) => {
                                                    if let Some(mut b) = this.browser.take() {
                                                        b.close();
                                                    }
                                                    this.loaded = false;
                                                    this.set_error(msg, cx);
                                                    false
                                                }
                                            })
                                            .unwrap_or(false);
                                        if !keep_running {
                                            break;
                                        }
                                    }
                                })
                                .detach();
                            }
                        }
                        Err(error) => {
                            this.error = Some(error);
                            if this.closing {
                                this.storage = None;
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
    }

    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) -> Option<Receiver<()>> {
        if self.closing || (self.browser.is_none() && !self.mounting) {
            return None;
        }
        self.closing = true;
        self.hide(false);
        if let Some(mut browser) = self.browser.take() {
            browser.close();
            drop(browser);
        }
        if !self.mounting {
            self.storage = None;
            return None;
        }
        let (done, finished) = async_channel::bounded(1);
        let clock = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            loop {
                let closed = view
                    .read_with(cx, |this, _| {
                        !this.mounting && this.browser.as_ref().is_none_or(SidebarBrowser::closed)
                    })
                    .unwrap_or(true);
                if closed {
                    let _ = view.update(cx, |this, _| {
                        this.storage = None;
                    });
                    break;
                }
                clock.timer(Duration::from_millis(20)).await;
            }
            drop(done);
        })
        .detach();
        Some(finished)
    }
}

impl Render for SidebarWebView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h_0()
            .min_w_0()
            .relative()
            .child(
                canvas(
                    move |bounds, window, app| {
                        let _ = view.update(app, |this, cx| this.layout(bounds, window, cx));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .when(
                self.error.is_some() || (self.url.is_some() && !self.loaded),
                |surface| {
                    surface
                        .p_3()
                        .text_sm()
                        .child(self.error.clone().unwrap_or_else(|| "正在打开网页…".into()))
                },
            )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Instant,
    };

    use gpui::{AppContext, Bounds, WindowBounds, WindowOptions, px, size};

    fn start_test_http_server() -> (Url, Arc<AtomicBool>, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        listener
            .set_nonblocking(true)
            .expect("set test server nonblocking");
        let hit = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let hit_clone = Arc::clone(&hit);
        let stop_clone = Arc::clone(&stop);
        thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0u8; 1024];
                        let _ = stream.read(&mut buf);
                        let body = "<html><body>dshr-webview2-ok</body></html>";
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                        hit_clone.store(true, Ordering::SeqCst);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = Url::parse(&format!("http://{addr}/")).expect("valid test server url");
        (url, hit, stop)
    }

    #[test]
    #[ignore = "requires live Win32 GPUI window and system WebView2 Runtime"]
    fn sidebar_webview_loads_local_http_url_and_handles_invalid_urls_e2e() {
        let (url, hit, stop) = start_test_http_server();
        let closed_listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let closed_addr = closed_listener.local_addr().expect("ephemeral local addr");
        drop(closed_listener);
        let closed_url =
            Url::parse(&format!("http://{closed_addr}/")).expect("valid closed port url");

        let hit_check = Arc::clone(&hit);
        let failed = Arc::new(std::sync::Mutex::new(None::<String>));
        let failed_out = Arc::clone(&failed);

        crate::desktop_application().run(move |app| {
            let bounds = Bounds::centered(None, size(px(800.), px(600.)), app);
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let view = cx.new(|_| SidebarWebView::default());
                        view.update(cx, |this, cx| {
                            // Verify unsafe schemes are rejected cleanly with localized error text.
                            for bad in ["file:///C:/Windows/win.ini", "javascript:alert(1)"] {
                                this.navigate(Url::parse(bad).unwrap(), cx);
                                let err = this
                                    .error_text()
                                    .expect("expected localized error for unsafe URL");
                                assert!(err.contains("HTTP"), "unexpected error for {bad}: {err}");
                            }
                            this.navigate(url.clone(), cx);
                            assert!(
                                this.error_text().is_none(),
                                "expected valid URL to clear previous error"
                            );
                        });
                        view
                    },
                )
                .expect("open WebView2 E2E window");

            let clock = app.background_executor().clone();
            let view = window.entity(app).expect("sidebar entity");
            app.spawn(async move |cx| {
                let deadline = Instant::now() + Duration::from_secs(20);
                while Instant::now() < deadline {
                    if hit_check.load(Ordering::SeqCst) {
                        break;
                    }
                    let err = view
                        .read_with(cx, |this, _| this.error.clone())
                        .unwrap_or(None);
                    if let Some(err) = err {
                        *failed_out.lock().unwrap() = Some(format!("SidebarWebView error: {err}"));
                        break;
                    }
                    clock.timer(Duration::from_millis(50)).await;
                }
                if failed_out.lock().unwrap().is_none() && !hit_check.load(Ordering::SeqCst) {
                    *failed_out.lock().unwrap() =
                        Some("Timed out waiting for WebView2 HTTP request".into());
                }

                // Verify a closed local port triggers NavigationFailed with a localized fallback.
                if failed_out.lock().unwrap().is_none() {
                    let _ = view.update(cx, |this, cx| {
                        this.navigate(closed_url.clone(), cx);
                    });
                    let fail_deadline = Instant::now() + Duration::from_secs(15);
                    let mut got_nav_failed = None;
                    while Instant::now() < fail_deadline {
                        let err = view
                            .read_with(cx, |this, _| this.error_text())
                            .unwrap_or(None);
                        if let Some(err) = err {
                            got_nav_failed = Some(err);
                            break;
                        }
                        clock.timer(Duration::from_millis(50)).await;
                    }
                    match got_nav_failed {
                        Some(msg) if msg.contains("网页加载失败") => {}
                        other => {
                            *failed_out.lock().unwrap() = Some(format!(
                                "Expected localized NavigationFailed for closed port {closed_url}, got {other:?}"
                            ));
                        }
                    }
                }

                let _ = view.update(cx, |this, cx| {
                    this.set_occluded(true);
                    this.set_occluded(false);
                    this.history(0);
                    this.hide(false);
                    let _ = this.shutdown(cx);
                });
                let _ = window.update(cx, |_, window, app| {
                    window.remove_window();
                    app.quit();
                });
            })
            .detach();
        });

        stop.store(true, Ordering::SeqCst);
        let err = failed.lock().unwrap().take();
        assert!(err.is_none(), "{err:?}");
        assert!(
            hit.load(Ordering::SeqCst),
            "WebView2 did not request test HTTP server"
        );
    }

    #[cfg(test)]
    pub(crate) fn start_test_http_server_for_e2e() -> (Url, Arc<AtomicBool>, Arc<AtomicBool>) {
        start_test_http_server()
    }
}
