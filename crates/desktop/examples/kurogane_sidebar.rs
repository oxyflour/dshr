//! Interactive Windows fixture for the unmodified DSH Web Client.
#[cfg(windows)]
#[path = "../src/sidebar_browser.rs"]
mod sidebar_browser;

#[cfg(windows)]
mod fixture {
    use std::{path::PathBuf, time::Duration};

    use gpui::{
        App, Application, Bounds, Context, Pixels, Render, Window, WindowBounds, WindowOptions,
        canvas, div, prelude::*, px, size,
    };
    use serde::Deserialize;
    use url::Url;
    use wry::raw_window_handle::HasWindowHandle;

    use super::sidebar_browser::{SidebarBrowser, dispatch_helper, physical_bounds};

    #[derive(Deserialize)]
    struct Input {
        url: String,
        profile: PathBuf,
        debug_port: u16,
    }

    struct View {
        input: Input,
        browser: Option<SidebarBrowser>,
        starting: bool,
        closing: bool,
    }

    impl View {
        fn layout(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
            let bounds = physical_bounds(bounds, window);
            if let Some(browser) = &mut self.browser {
                browser.set_bounds(bounds);
                return;
            }
            if self.starting {
                return;
            }
            self.starting = true;
            let window_handle = Window::window_handle(window);
            let view = cx.weak_entity();
            let url = Url::parse(&self.input.url).expect("fixture URL");
            let profile = self.input.profile.clone();
            let port = self.input.debug_port.to_string();
            let foreground = cx.foreground_executor().clone();
            let clock = cx.background_executor().clone();
            let mut app = cx.to_async();
            cx.foreground_executor()
                .spawn(async move {
                    let parent = window_handle
                        .update(&mut app, |_, window, _| {
                            HasWindowHandle::window_handle(window)
                                .expect("GPUI must have a HWND")
                                .as_raw()
                        })
                        .expect("fixture window must live through initialization");
                    let mut browser = SidebarBrowser::start(
                        parent,
                        bounds,
                        &url,
                        &profile,
                        |app| {
                            app.chromium_flag_with_value("remote-debugging-address", "127.0.0.1")
                                .chromium_flag_with_value("remote-debugging-port", port)
                        },
                        &foreground,
                        clock,
                    )
                    .expect("start Kurogane sidebar");
                    assert_eq!(browser.browser_count(), 1);
                    browser.set_visible(true);
                    println!("sidebar-ready {:?}", browser.browser().id());
                    let _ = view.update(&mut app, |this, _| this.browser = Some(browser));
                })
                .detach();
        }
    }

    impl Render for View {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            div()
                .size_full()
                .flex()
                .bg(gpui::rgb(0x181818))
                .text_color(gpui::rgb(0xeeeeee))
                .child(div().w(px(240.)).h_full().p_4().child("DSHR"))
                .child(
                    canvas(
                        move |bounds, window, app| {
                            view.update(app, |this, cx| this.layout(bounds, window, cx))
                        },
                        |_, _, _, _| {},
                    )
                    .flex_1()
                    .h_full(),
                )
        }
    }

    pub fn run() {
        if !kurogane::is_browser_process() {
            dispatch_helper();
        }
        let path = std::env::args_os().nth(1).expect("fixture input path");
        let input: Input =
            serde_json::from_slice(&std::fs::read(path).expect("read fixture input"))
                .expect("parse fixture input");
        Application::new().run(move |app: &mut App| {
            let bounds = Bounds::centered(None, size(px(1300.), px(800.)), app);
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, app| {
                    window.set_window_title("DSHR");
                    let view = app.new(|_| View {
                        input,
                        browser: None,
                        starting: false,
                        closing: false,
                    });
                    let state = view.clone();
                    window.on_window_should_close(app, move |window, app| {
                        let started = state.update(app, |this, _| {
                            let Some(browser) = &this.browser else {
                                return false;
                            };
                            if this.closing {
                                return false;
                            }
                            this.closing = true;
                            browser.close();
                            true
                        });
                        if started {
                            let state = state.clone();
                            let clock = app.background_executor().clone();
                            window
                                .spawn(app, async move |cx| {
                                    loop {
                                        let closed = cx
                                            .update(|_, app| {
                                                state
                                                    .read(app)
                                                    .browser
                                                    .as_ref()
                                                    .is_none_or(SidebarBrowser::closed)
                                            })
                                            .unwrap_or(true);
                                        if closed {
                                            let _ = cx.update(|window, app| {
                                                window.remove_window();
                                                app.quit();
                                            });
                                            return;
                                        }
                                        clock.timer(Duration::from_millis(20)).await;
                                    }
                                })
                                .detach();
                        }
                        false
                    });
                    view
                },
            )
            .expect("open GPUI fixture window");
            app.activate(true);
        });
    }
}

#[cfg(windows)]
fn main() {
    fixture::run();
}

#[cfg(not(windows))]
fn main() {}
