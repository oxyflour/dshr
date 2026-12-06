use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use async_channel::Receiver;
use gpui::{App, Bounds, Context, EventEmitter, Pixels, Rgba, Window, canvas, div, prelude::*};
use kurogane::BrowserBounds;
use raw_window_handle::HasWindowHandle;
use rok_ui::prelude::Theme;
use serde_json::json;
use url::Url;

use crate::{
    compat_question_drafts::CompatQuestionDrafts,
    compatibility_host::PluginsPage,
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
    SettingsReady(u64),
    SettingsClosed(u64),
    Schedule(ScheduleNavigation),
    Draft(DraftUpdate),
}

pub(crate) struct SettingsClosed;

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum ScheduleNavigation {
    OpenScheduledSession { session_id: String },
    StartScheduleConversation { prompt: String },
}

impl ScheduleNavigation {
    pub(super) fn valid(&self) -> bool {
        match self {
            Self::OpenScheduledSession { session_id } => {
                !session_id.is_empty()
                    && session_id.len() <= 256
                    && !session_id.chars().any(char::is_control)
            }
            Self::StartScheduleConversation { prompt } => {
                prompt.len() <= 2048
                    && !prompt.trim().is_empty()
                    && !prompt
                        .chars()
                        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DraftUpdate {
    session_id: String,
    body: String,
}

struct PendingSelection {
    request_id: String,
    session_id: String,
    tab: SidebarTab,
    activated: bool,
    page: Option<PluginsPage>,
}

/// Owns the desktop-lifetime DSH sidebar Host and its single Chromium browser.
/// Selecting a Session updates the original Client in place.
#[derive(Default)]
pub(crate) struct SidebarWebView {
    host: Option<SidebarHost>,
    browser: Option<SidebarBrowser>,
    url: Option<Url>,
    profile: Option<PathBuf>,
    data_home: Option<PathBuf>,
    initialized_drafts: Option<String>,
    bounds: Option<BrowserBounds>,
    mounting: bool,
    loaded: bool,
    visible: bool,
    occluded: bool,
    page: Option<PluginsPage>,
    settings_revision: u64,
    settings_ready: bool,
    settings_theme: Option<Theme>,
    closing: bool,
    selection: Option<PendingSelection>,
    resources: Vec<SidebarRequest>,
    error: Option<String>,
}

impl EventEmitter<SidebarChrome> for SidebarWebView {}
impl EventEmitter<UiPreferences> for SidebarWebView {}
impl EventEmitter<ScheduleNavigation> for SidebarWebView {}
impl EventEmitter<SettingsClosed> for SidebarWebView {}

impl SidebarWebView {
    pub(super) fn probe(url: Url, profile: PathBuf) -> Self {
        Self {
            url: Some(url),
            profile: Some(profile),
            visible: true,
            loaded: true,
            ..Self::default()
        }
    }
    fn ensure_host(&mut self, data_home: &Path, cx: &mut Context<Self>) -> std::io::Result<()> {
        if self.host.is_none() {
            let (host, events, profile) = SidebarHost::start(data_home)?;
            self.profile = Some(profile);
            self.data_home = Some(data_home.to_owned());
            self.host = Some(host);
            cx.observe_global::<Theme>(|this, cx| this.sync_settings_theme(cx))
                .detach();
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

    pub(crate) fn shared_host(
        &mut self,
        data_home: &Path,
        cx: &mut Context<Self>,
    ) -> std::io::Result<crate::sidebar_host::SharedHost> {
        self.ensure_host(data_home, cx)?;
        Ok(self
            .host
            .as_ref()
            .expect("desktop Host started")
            .shared
            .clone())
    }

    pub(crate) fn open_page(
        &mut self,
        page: PluginsPage,
        data_home: &Path,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        self.page = Some(page);
        self.visible = true;
        self.error = self
            .ensure_host(data_home, cx)
            .err()
            .map(|error| error.to_string());
        if page == PluginsPage::Settings {
            self.settings_revision += 1;
            self.settings_ready = false;
            let revision = self.settings_revision;
            let timer = cx.background_executor().timer(Duration::from_secs(30));
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| {
                    if this.is_current_settings(revision)
                        && !this.settings_ready
                        && this.error.is_none()
                    {
                        this.error = Some("设置加载超时，请关闭后重新打开。".into());
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.update_browser_visibility();
        self.sync_settings_theme(cx);
        self.flush();
        cx.notify();
    }

    pub(crate) fn open(
        &mut self,
        session: SidebarSelection,
        tab: SidebarTab,
        page: Option<PluginsPage>,
        data_home: &Path,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        self.visible = true;
        self.page = page;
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
                page,
            });
            Ok(())
        })();
        if let Err(error) = result {
            self.error = Some(error.to_string());
        }
        self.update_browser_visibility();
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
                if self.page != selected.page {
                    return;
                }
                self.error = error;
                self.update_browser_visibility();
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
        if self.loaded
            && let Some(browser) = &self.browser
        {
            browser.browser().execute_javascript(
                "globalThis.__DSHR_SIDEBAR_REQUEST__={page:'hidden'};window.dispatchEvent(new CustomEvent('dshr:sidebar-select',{detail:{page:'hidden'}}));",
                "", 0,
            );
        }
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
        let visible = self.visible
            && !self.occluded
            && !self.closing
            && self.error.is_none()
            && !self.settings_loading();
        if let Some(browser) = &mut self.browser {
            browser.set_visible(visible);
        }
    }

    fn settings_loading(&self) -> bool {
        self.page == Some(PluginsPage::Settings) && !self.settings_ready
    }

    fn is_current_settings(&self, revision: u64) -> bool {
        self.visible
            && self.page == Some(PluginsPage::Settings)
            && self.settings_revision == revision
    }

    fn sync_settings_theme(&mut self, cx: &App) {
        let Some(browser) = &self.browser else {
            return;
        };
        if !self.loaded || !self.visible || self.page != Some(PluginsPage::Settings) {
            return;
        }
        let theme = Theme::global(cx);
        if self.settings_theme.as_ref() == Some(theme) {
            return;
        }
        let colors = &theme.colors;
        let tokens = json!({
            "background": Rgba::from(colors.background),
            "foreground": Rgba::from(colors.foreground),
            "card": Rgba::from(colors.card),
            "popover": Rgba::from(colors.popover),
            "primary": Rgba::from(colors.primary),
            "primary-foreground": Rgba::from(colors.primary_foreground),
            "muted": Rgba::from(colors.muted),
            "muted-foreground": Rgba::from(colors.muted_foreground),
            "accent": Rgba::from(colors.accent),
            "accent-foreground": Rgba::from(colors.accent_foreground),
            "border": Rgba::from(colors.border),
            "input": Rgba::from(colors.input),
            "ring": Rgba::from(colors.ring),
            "destructive": Rgba::from(colors.destructive_text),
            "radius": format!("{}px", f32::from(theme.radius)),
            "card-radius": format!("{}px", f32::from(theme.radius_extra_large())),
            "font-size": format!("{}px", f32::from(theme.font_size)),
            "scheme": if theme.mode.is_dark() { "dark" } else { "light" },
        });
        let stylesheet = json!(include_str!("../compat/settings.css"));
        browser.browser().execute_javascript(
            &format!(
                "{{
                    const root = document.documentElement;
                    for (const [name, value] of Object.entries({tokens})) {{
                        root.style.setProperty('--dshr-settings-' + name, value);
                    }}
                    if (!document.getElementById('dshr-settings-style')) {{
                        const style = document.createElement('style');
                        style.id = 'dshr-settings-style';
                        style.textContent = {stylesheet};
                        document.head.append(style);
                    }}
                }}"
            ),
            "",
            0,
        );
        self.settings_theme = Some(theme.clone());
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
        let request = if self.page == Some(PluginsPage::Settings) {
            json!({ "page": "settings", "settingsRevision": self.settings_revision })
        } else if let Some(page) = self.page.filter(|page| !page.has_session()) {
            json!({ "page": page.name() })
        } else {
            let Some(selected) = self
                .selection
                .as_mut()
                .filter(|selected| selected.activated)
            else {
                return;
            };
            let items = std::mem::take(&mut self.resources);
            if self.initialized_drafts.as_ref() != Some(&selected.session_id)
                && let (Some(home), Some(url)) = (&self.data_home, &self.url)
                && let Ok(script) = CompatQuestionDrafts::new(home, &selected.session_id)
                    .initialization(&url.origin())
            {
                browser.browser().execute_javascript(&script, "", 0);
                self.initialized_drafts = Some(selected.session_id.clone());
            }
            let request = json!({ "page": selected.page.map(PluginsPage::name).unwrap_or("sidebar"),
                "sessionId": selected.session_id, "tab": selected.tab.name(), "items": items });
            selected.tab = SidebarTab::Current;
            request
        };
        browser.browser().execute_javascript(
            &format!("{{ const request={request};globalThis.__DSHR_SIDEBAR_REQUEST__=request;window.dispatchEvent(new CustomEvent('dshr:sidebar-select',{{detail:request}})); }}"),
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
                                let settings_ready = send.clone();
                                let settings_closed = send.clone();
                                let navigation = send.clone();
                                let drafts = send.clone();
                                app.command("dshr.sidebar.ready", move |(): (), _| {
                                    let _ = ready.try_send(PageEvent::Ready);
                                    Ok(())
                                })
                                .command("dshr.sidebar.settings-ready", move |revision: u64, _| {
                                    let _ = settings_ready.try_send(PageEvent::SettingsReady(revision));
                                    Ok(())
                                })
                                .command("dshr.sidebar.settings-closed", move |revision: u64, _| {
                                    let _ = settings_closed.try_send(PageEvent::SettingsClosed(revision));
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
                                .command("dshr.sidebar.schedule", move |request: ScheduleNavigation, _| {
                                    if request.valid() { let _ = navigation.try_send(PageEvent::Schedule(request)); }
                                    Ok(())
                                })
                                .command("dshr.sidebar.question-draft", move |update: DraftUpdate, _| {
                                    if update.body.len() <= 1024 * 1024 { let _ = drafts.try_send(PageEvent::Draft(update)); }
                                    Ok(())
                                })
                                .permit("dshr.sidebar.ready", [origin.clone()])
                                .permit("dshr.sidebar.settings-ready", [origin.clone()])
                                .permit("dshr.sidebar.settings-closed", [origin.clone()])
                                .permit("dshr.sidebar.schedule", [origin.clone()])
                                .permit("dshr.sidebar.question-draft", [origin.clone()])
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
                                if this.closing {
                                    browser.close();
                                }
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
                while let Ok(event) = page_events.recv().await {
                    if view
                        .update(&mut app, |this, cx| match event {
                            PageEvent::Ready => {
                                this.loaded = true;
                                this.settings_theme = None;
                                this.sync_settings_theme(cx);
                                this.flush();
                                cx.notify();
                            }
                            PageEvent::Chrome(chrome) => cx.emit(chrome),
                            PageEvent::SettingsReady(revision) => {
                                if this.is_current_settings(revision) && this.error.is_none() {
                                    this.settings_ready = true;
                                    this.update_browser_visibility();
                                    cx.notify();
                                }
                            }
                            PageEvent::SettingsClosed(revision) => {
                                if this.is_current_settings(revision) {
                                    cx.emit(SettingsClosed);
                                }
                            }
                            PageEvent::Schedule(request) => {
                                if this.visible && this.page == Some(PluginsPage::Schedules) {
                                    cx.emit(request);
                                }
                            }
                            PageEvent::Draft(update) => {
                                if let Some(home) = &this.data_home
                                    && this.selection.as_ref().is_some_and(|selected| selected.session_id == update.session_id)
                                    && let Err(error) = CompatQuestionDrafts::new(home, &update.session_id).receive(&update.body)
                                {
                                    eprintln!("dshr: cannot persist the compatibility question draft: {error}");
                                }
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

    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) -> Option<Receiver<()>> {
        if self.closing || (self.host.is_none() && self.browser.is_none() && !self.mounting) {
            return None;
        }
        let host = self.host.take();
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
            if let Some(host) = host {
                host.stop();
                let _ = host.finished.recv().await;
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
            .when(
                !self.loaded || self.settings_loading() || self.error.is_some(),
                |surface| {
                    surface
                        .p_3()
                        .text_sm()
                        .child(self.error.clone().unwrap_or_else(|| {
                            if self.page == Some(PluginsPage::Settings) {
                                "正在打开设置…".into()
                            } else {
                                "正在打开官方插件…".into()
                            }
                        }))
                },
            )
    }
}
