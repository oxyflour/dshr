use std::{path::PathBuf, time::Duration};

use crate::sidebar_browser::{SidebarBrowser, physical_bounds};
use async_channel::Receiver;
use gpui::{Bounds, Context, Pixels, Window, canvas, div, prelude::*};
use kurogane::BrowserBounds;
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

    pub(crate) fn navigate(&mut self, url: Url, cx: &mut Context<Self>) {
        if self.closing || !crate::web_compat::external(&url) {
            return;
        }
        if self.profile.is_none() {
            match tempfile::tempdir() {
                Ok(dir) => {
                    self.profile = Some(dir.path().to_owned());
                    self.storage = Some(dir);
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        }
        self.error = None;
        self.visible = true;
        if let Some(browser) = &self.browser {
            browser.browser().navigate(url.as_str());
        }
        self.url = Some(url);
        self.update_browser_visibility();
        cx.notify();
    }

    pub(crate) fn history(&self, direction: i8) {
        if let Some(browser) = &self.browser {
            match direction {
                -1 => browser.browser().go_back(),
                1 => browser.browser().go_forward(),
                _ => browser.browser().reload(),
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
        let foreground = cx.foreground_executor().clone();
        let clock = cx.background_executor().clone();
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
                            |app| app,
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
                                if this.closing {
                                    browser.close();
                                }
                                if let Some(next) = &this.url
                                    && *next != url
                                {
                                    browser.browser().navigate(next.as_str());
                                }
                                this.loaded = true;
                                this.browser = Some(browser);
                                this.update_browser_visibility();
                            }
                            Err(error) => this.error = Some(error),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            })
            .detach();
    }

    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) -> Option<Receiver<()>> {
        if self.closing || (self.browser.is_none() && !self.mounting) {
            return None;
        }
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
                surface
                    .p_3()
                    .text_sm()
                    .child(self.error.clone().unwrap_or_else(|| "正在打开网页…".into()))
            })
    }
}
