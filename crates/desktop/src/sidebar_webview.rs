use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use async_channel::Receiver;
use gpui::{Bounds, Context, EventEmitter, Pixels, Window, canvas, div, prelude::*};
use kurogane::BrowserBounds;
use serde_json::json;
use url::Url;
use wry::raw_window_handle::HasWindowHandle;

use crate::{
    file_preview::SidebarRequest,
    sidebar_browser::{SidebarBrowser, physical_bounds},
    sidebar_host::{SidebarHost, SidebarHostEvent, SidebarSelection},
    ui_preferences::UiPreferences,
};

#[derive(Clone, Copy)]
pub(crate) enum SidebarTab {
    Current,
    Files,
}

impl SidebarTab {
    fn name(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Files => "files",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SidebarChrome {
    Collapsed,
    Docked,
    Fullscreen,
}

enum PageEvent {
    Ready,
    Chrome(SidebarChrome),
}

struct PendingSelection {
    request_id: String,
    session_id: String,
    tab: SidebarTab,
    activated: bool,
}

/// Owns the desktop-lifetime DSH sidebar Host and its single Chromium browser.
/// Selecting a Session updates the original Client in place.
#[derive(Default)]
pub(crate) struct SidebarWebView {
    host: Option<SidebarHost>,
    browser: Option<SidebarBrowser>,
    url: Option<Url>,
    profile: Option<PathBuf>,
    bounds: Option<BrowserBounds>,
    mounting: bool,
    loaded: bool,
    visible: bool,
    manager: bool,
    closing: bool,
    selection: Option<PendingSelection>,
    resources: Vec<SidebarRequest>,
    error: Option<String>,
}

impl EventEmitter<SidebarChrome> for SidebarWebView {}
impl EventEmitter<UiPreferences> for SidebarWebView {}

impl SidebarWebView {
    fn ensure_host(&mut self, data_home: &Path, cx: &mut Context<Self>) -> std::io::Result<()> {
        if self.host.is_none() {
            let (host, events, profile) = SidebarHost::start(data_home)?;
            self.profile = Some(profile);
            self.host = Some(host);
            cx.spawn(async move |view, cx| {
                while let Ok(event) = events.recv().await {
                    if view
                        .update(cx, |this, cx| this.host_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        Ok(())
    }

    pub(crate) fn open_manager(&mut self, data_home: &Path, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.manager = true;
        self.visible = true;
        self.error = self
            .ensure_host(data_home, cx)
            .err()
            .map(|error| error.to_string());
        if let Some(browser) = &mut self.browser {
            browser.set_visible(self.error.is_none());
        }
        self.flush();
        cx.notify();
    }

    pub(crate) fn open(
        &mut self,
        session: SidebarSelection,
        tab: SidebarTab,
        data_home: &Path,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        self.visible = true;
        self.manager = false;
        self.error = None;
        if self
            .selection
            .as_ref()
            .is_none_or(|current| current.session_id != session.id)
        {
            self.resources.clear();
        }
        let result = (|| -> std::io::Result<()> {
            self.ensure_host(data_home, cx)?;
            let request_id = dshr_agent_core::new_id()?;
            let session_id = session.id.clone();
            self.host
                .as_ref()
                .expect("sidebar Host started")
                .select(request_id.clone(), session)?;
            self.selection = Some(PendingSelection {
                request_id,
                session_id,
                tab,
                activated: false,
            });
            Ok(())
        })();
        if let Err(error) = result {
            self.error = Some(error.to_string());
        }
        if let Some(browser) = &mut self.browser {
            browser.set_visible(self.error.is_none());
        }
        cx.notify();
    }

    fn host_event(&mut self, event: SidebarHostEvent, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        match event {
            SidebarHostEvent::Ready(url) => self.url = Some(url),
            SidebarHostEvent::Activated {
                id,
                session_id,
                error,
            } => {
                let Some(selected) = &mut self.selection else {
                    return;
                };
                if selected.request_id != id || selected.session_id != session_id {
                    return;
                }
                selected.activated = error.is_none();
                if self.manager {
                    return;
                }
                self.error = error;
                if let Some(browser) = &mut self.browser {
                    browser.set_visible(self.visible && self.error.is_none());
                }
                self.flush();
            }
            SidebarHostEvent::Failed(error) => {
                self.error = Some(error);
                self.hide_browser();
            }
            SidebarHostEvent::UiPreferences(preferences) => cx.emit(preferences),
        }
        cx.notify();
    }

    pub(crate) fn queue(&mut self, request: SidebarRequest, cx: &mut Context<Self>) {
        self.resources.push(request);
        self.flush();
        cx.notify();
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

    pub(crate) fn detach_session(&mut self) {
        self.hide(false);
        self.selection = None;
        self.resources.clear();
    }

    fn flush(&mut self) {
        let Some(browser) = &self.browser else {
            return;
        };
        if !self.loaded || !self.visible {
            return;
        }
        let request = if self.manager {
            json!({ "page": "manager" })
        } else {
            let Some(selected) = self
                .selection
                .as_mut()
                .filter(|selected| selected.activated)
            else {
                return;
            };
            let items = std::mem::take(&mut self.resources);
            let request = json!({ "sessionId": selected.session_id, "tab": selected.tab.name(), "items": items });
            selected.tab = SidebarTab::Current;
            request
        };
        browser.browser().execute_javascript(
            &format!("globalThis.__DSHR_SIDEBAR_REQUEST__={request};window.dispatchEvent(new Event('dshr:sidebar-select'));"),
            "",
            0,
        );
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = physical_bounds(bounds, window);
        self.bounds = Some(bounds);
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
        let foreground = cx.foreground_executor().clone();
        let clock = cx.background_executor().clone();
        let (send, page_events) = async_channel::unbounded();
        let view = cx.weak_entity();
        let mut app = cx.to_async();
        cx.foreground_executor()
            .spawn(async move {
                let parent = window.update(&mut app, |_, window, _| {
                    HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
                });
                let browser = parent
                    .map_err(|error| error.to_string())
                    .and_then(|parent| parent.map_err(|error| error.to_string()))
                    .and_then(|parent| {
                        SidebarBrowser::start(
                            parent,
                            bounds,
                            &url,
                            &profile,
                            |app| {
                                let origin = kurogane::Origin::from_url(url.as_str());
                                let ready = send.clone();
                                app.command("dshr.sidebar.ready", move |(): (), _| {
                                    let _ = ready.try_send(PageEvent::Ready);
                                    Ok(())
                                })
                                .command("dshr.sidebar.chrome", move |mode: String, _| {
                                    let chrome = match mode.as_str() {
                                        "collapsed" => Some(SidebarChrome::Collapsed),
                                        "push" => Some(SidebarChrome::Docked),
                                        "fullscreen" => Some(SidebarChrome::Fullscreen),
                                        _ => None,
                                    };
                                    if let Some(mode) = chrome {
                                        let _ = send.try_send(PageEvent::Chrome(mode));
                                    }
                                    Ok(())
                                })
                                .permit("dshr.sidebar.ready", [origin.clone()])
                                .permit("dshr.sidebar.chrome", [origin])
                            },
                            &foreground,
                            clock,
                        )
                        .map_err(|error| error.to_string())
                    });
                if view
                    .update(&mut app, |this, cx| {
                        this.mounting = false;
                        match browser {
                            Ok(mut browser) => {
                                debug_assert_eq!(browser.browser_count(), 1);
                                if let Some(bounds) = this.bounds {
                                    browser.set_bounds(bounds);
                                }
                                browser.set_visible(
                                    this.visible && !this.closing && this.error.is_none(),
                                );
                                if this.closing {
                                    browser.close();
                                }
                                this.browser = Some(browser);
                            }
                            Err(error) => this.error = Some(error),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                while let Ok(event) = page_events.recv().await {
                    if view
                        .update(&mut app, |this, cx| match event {
                            PageEvent::Ready => {
                                this.loaded = true;
                                this.flush();
                                cx.notify();
                            }
                            PageEvent::Chrome(chrome) => cx.emit(chrome),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
    }

    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) -> Option<Receiver<()>> {
        let host = self.host.take()?;
        self.closing = true;
        self.hide(false);
        if let Some(browser) = &self.browser {
            browser.close();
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
                    break;
                }
                clock.timer(Duration::from_millis(20)).await;
            }
            host.stop();
            let _ = host.finished.recv().await;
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
            .size_full()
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
            .when(!self.loaded || self.error.is_some(), |surface| {
                surface.p_3().text_sm().child(
                    self.error
                        .clone()
                        .unwrap_or_else(|| "正在打开官方插件…".into()),
                )
            })
    }
}
