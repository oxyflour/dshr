use gpui::{
    AnyElement, Context, Div, KeyDownEvent, PathBuilder, Stateful, Window, WindowControlArea,
    bounds, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use rok_ui::prelude::{ActiveTheme, Button, Dialog, IconName, input as input_actions};

use super::{
    Conversation, PasteWithAttachments,
    react_host::{PopupAnchor, PortalPlacement, anchored_portal_at, track_popup_anchor},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TitlebarMenu {
    Application,
    Edit,
}

#[derive(Default)]
pub(super) struct TitlebarState {
    open_menu: Option<TitlebarMenu>,
    about_open: bool,
    app_anchor: PopupAnchor,
    edit_anchor: PopupAnchor,
}

impl TitlebarState {
    pub(super) fn is_occluding(&self) -> bool {
        self.open_menu.is_some() || self.about_open
    }
}

#[derive(Clone, Copy)]
enum CaptionIcon {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn caption_icon(kind: CaptionIcon) -> Div {
    div().size(px(10.)).child(
        canvas(
            |_, _, _| (),
            move |area, (), window, _| {
                let color = window.text_style().color;
                let left = area.left();
                let top = area.top();
                let right = area.right();
                let bottom = area.bottom();
                let stroke = px(1.);
                let mut paint_rect = |origin, extent| {
                    window.paint_quad(fill(bounds(origin, extent), color));
                };
                match kind {
                    CaptionIcon::Minimize => {
                        let y = top + px(4.5);
                        paint_rect(point(left, y), size(area.size.width, stroke));
                    }
                    CaptionIcon::Maximize => {
                        let w = area.size.width;
                        let h = area.size.height;
                        paint_rect(point(left, top), size(w, stroke));
                        paint_rect(point(left, bottom - stroke), size(w, stroke));
                        paint_rect(point(left, top), size(stroke, h));
                        paint_rect(point(right - stroke, top), size(stroke, h));
                    }
                    CaptionIcon::Restore => {
                        let front = px(8.);
                        let fy = top + px(2.);
                        // Front square (bottom-left 8x8)
                        paint_rect(point(left, fy), size(front, stroke));
                        paint_rect(point(left, bottom - stroke), size(front, stroke));
                        paint_rect(point(left, fy), size(stroke, front));
                        paint_rect(point(left + front - stroke, fy), size(stroke, front));
                        // Back square top-right L-frame (offset +2, -2)
                        paint_rect(point(left + px(2.), top), size(front, stroke));
                        paint_rect(point(left + px(2.), top), size(stroke, px(2.)));
                        paint_rect(point(right - stroke, top), size(stroke, front));
                        paint_rect(
                            point(left + front, top + front - stroke),
                            size(px(2.), stroke),
                        );
                    }
                    CaptionIcon::Close => {
                        let mut a = PathBuilder::stroke(px(1.1));
                        a.move_to(point(left + px(0.5), top + px(0.5)));
                        a.line_to(point(right - px(0.5), bottom - px(0.5)));
                        if let Ok(path) = a.build() {
                            window.paint_path(path, color);
                        }
                        let mut b = PathBuilder::stroke(px(1.1));
                        b.move_to(point(right - px(0.5), top + px(0.5)));
                        b.line_to(point(left + px(0.5), bottom - px(0.5)));
                        if let Ok(path) = b.build() {
                            window.paint_path(path, color);
                        }
                    }
                }
            },
        )
        .size_full(),
    )
}

fn bar_menu_button(
    id: &'static str,
    label: &'static str,
    open: bool,
    anchor: PopupAnchor,
    colors: &rok_ui::prelude::ThemeColors,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .relative()
        .h(px(28.))
        .px(px(10.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.))
        .text_color(if open {
            colors.foreground
        } else {
            colors.secondary_foreground
        })
        .cursor_pointer()
        .when(open, |button| button.bg(colors.accent))
        .hover(|style| style.bg(colors.accent).text_color(colors.foreground))
        .child(track_popup_anchor(anchor))
        .child(label)
}

fn menu_item_row(
    id: &'static str,
    label: &'static str,
    shortcut: Option<&'static str>,
    disabled: bool,
    colors: &rok_ui::prelude::ThemeColors,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(10.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_between()
        .gap_6()
        .text_size(px(13.))
        .text_color(if disabled {
            colors.muted_foreground
        } else {
            colors.popover_foreground
        })
        .when(disabled, |row| row.opacity(0.5))
        .when(!disabled, |row| {
            row.cursor_pointer().hover(|style| style.bg(colors.accent))
        })
        .child(label)
        .when_some(shortcut, |row, keys| {
            row.child(
                div()
                    .text_size(px(12.))
                    .text_color(colors.muted_foreground)
                    .child(keys),
            )
        })
}

fn menu_separator(colors: &rok_ui::prelude::ThemeColors) -> Div {
    div().my_1().h(px(1.)).w_full().bg(colors.border)
}

impl Conversation {
    pub(super) fn windows_titlebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if window.is_fullscreen() {
            return None;
        }
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let colors = &theme.colors;
        let symbol = rgb(if dark { 0xf9fafb } else { 0x0f1115 });
        let maximized = window.is_maximized();
        let open_menu = self.titlebar.open_menu;
        let controls = self.react_sidebar_titlebar_controls(cx).unwrap_or_else(|| {
            Button::new("fallback-sidebar-toggle")
                .icon_only(IconName::PanelLeft)
                .ghost()
                .small()
                .w(px(28.))
                .h(px(28.))
                .disabled(true)
                .into_any_element()
        });
        let app_button = bar_menu_button(
            "titlebar-menu-application",
            "应用",
            open_menu == Some(TitlebarMenu::Application),
            self.titlebar.app_anchor.clone(),
            colors,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.titlebar.open_menu = match this.titlebar.open_menu {
                Some(TitlebarMenu::Application) => None,
                _ => Some(TitlebarMenu::Application),
            };
            cx.notify();
        }));
        let edit_button = bar_menu_button(
            "titlebar-menu-edit",
            "编辑",
            open_menu == Some(TitlebarMenu::Edit),
            self.titlebar.edit_anchor.clone(),
            colors,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.titlebar.open_menu = match this.titlebar.open_menu {
                Some(TitlebarMenu::Edit) => None,
                _ => Some(TitlebarMenu::Edit),
            };
            cx.notify();
        }));

        Some(
            div()
                .id("windows-titlebar")
                .h(px(40.))
                .w_full()
                .flex_shrink_0()
                .bg(colors.muted)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .pl(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(controls)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(app_button)
                                .child(edit_button),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .when(!maximized, |area| area.pt(px(4.)))
                        .child(
                            div()
                                .id("titlebar-drag")
                                .size_full()
                                .window_control_area(WindowControlArea::Drag),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .h_full()
                        .child(
                            div()
                                .id("titlebar-min")
                                .w(px(46.))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(symbol)
                                .window_control_area(WindowControlArea::Min)
                                .hover(|style| style.bg(colors.accent))
                                .child(caption_icon(CaptionIcon::Minimize)),
                        )
                        .child(
                            div()
                                .id("titlebar-max")
                                .w(px(46.))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(symbol)
                                .window_control_area(WindowControlArea::Max)
                                .hover(|style| style.bg(colors.accent))
                                .child(caption_icon(if maximized {
                                    CaptionIcon::Restore
                                } else {
                                    CaptionIcon::Maximize
                                })),
                        )
                        .child(
                            div()
                                .id("titlebar-close")
                                .w(px(46.))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(symbol)
                                .window_control_area(WindowControlArea::Close)
                                .hover(|style| style.bg(rgb(0xe81123)).text_color(rgb(0xffffff)))
                                .child(caption_icon(CaptionIcon::Close)),
                        ),
                ),
        )
    }

    pub(super) fn titlebar_overlay(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.titlebar.open_menu?;
        let colors = &cx.theme().colors;
        let (anchor, content) = match menu {
            TitlebarMenu::Application => (
                self.titlebar.app_anchor.clone(),
                div()
                    .w(px(210.))
                    .p_1()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.popover)
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .child(
                        menu_item_row(
                            "titlebar-app-about",
                            "关于 DeepSeek Harness",
                            None,
                            false,
                            colors,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.titlebar.open_menu = None;
                            this.titlebar.about_open = true;
                            cx.notify();
                        })),
                    )
                    .child(menu_separator(colors))
                    .child(
                        menu_item_row("titlebar-app-settings", "设置…", None, self.closing, colors)
                            .when(!self.closing, |row| {
                                row.on_click(cx.listener(|this, _, _, cx| {
                                    this.titlebar.open_menu = None;
                                    this.open_hosted_desktop_settings(cx);
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(menu_separator(colors))
                    .child(
                        menu_item_row("titlebar-app-exit", "退出", None, self.closing, colors)
                            .when(!self.closing, |row| {
                                row.on_click(cx.listener(|this, _, window, cx| {
                                    this.titlebar.open_menu = None;
                                    if this.request_close(window.window_handle(), cx) {
                                        window.remove_window();
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .into_any_element(),
            ),
            TitlebarMenu::Edit => (
                self.titlebar.edit_anchor.clone(),
                div()
                    .w(px(184.))
                    .p_1()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.popover)
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .child(menu_item_row(
                        "titlebar-edit-undo",
                        "撤销",
                        Some("Ctrl+Z"),
                        true,
                        colors,
                    ))
                    .child(menu_item_row(
                        "titlebar-edit-redo",
                        "重做",
                        Some("Ctrl+Y"),
                        true,
                        colors,
                    ))
                    .child(menu_separator(colors))
                    .child(
                        menu_item_row("titlebar-edit-cut", "剪切", Some("Ctrl+X"), false, colors)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.titlebar.open_menu = None;
                                window.dispatch_action(Box::new(input_actions::Cut), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        menu_item_row("titlebar-edit-copy", "复制", Some("Ctrl+C"), false, colors)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.titlebar.open_menu = None;
                                window.dispatch_action(Box::new(input_actions::Copy), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        menu_item_row("titlebar-edit-paste", "粘贴", Some("Ctrl+V"), false, colors)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.titlebar.open_menu = None;
                                if this.composer.read(cx).focus_handle_ref().is_focused(window) {
                                    window.dispatch_action(Box::new(PasteWithAttachments), cx);
                                } else {
                                    window.dispatch_action(Box::new(input_actions::Paste), cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        menu_item_row("titlebar-edit-delete", "删除", None, false, colors)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.titlebar.open_menu = None;
                                window.dispatch_action(Box::new(input_actions::DeleteForward), cx);
                                cx.notify();
                            })),
                    )
                    .child(menu_separator(colors))
                    .child(
                        menu_item_row(
                            "titlebar-edit-select-all",
                            "全选",
                            Some("Ctrl+A"),
                            false,
                            colors,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.titlebar.open_menu = None;
                            window.dispatch_action(Box::new(input_actions::SelectAll), cx);
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            ),
        };
        anchored_portal_at(
            &cx.entity(),
            anchor,
            content,
            PortalPlacement::Below,
            |this| {
                this.titlebar.open_menu = None;
            },
        )
    }

    pub(super) fn titlebar_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.key == "escape" && self.titlebar.open_menu.is_some() {
            self.titlebar.open_menu = None;
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn about_dialog(&self, cx: &Context<Self>) -> Option<Dialog> {
        if !self.titlebar.about_open {
            return None;
        }
        let colors = &cx.theme().colors;
        Some(
            Dialog::new("about-deepseek-harness")
                .open(true)
                .title("关于 DeepSeek Harness")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_sm()
                        .child("DeepSeek Harness")
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child("兼容版本 V0.3.0-rc.1 (DSHR)"),
                        ),
                )
                .on_close(cx.listener(|this, _, _, cx| {
                    this.titlebar.about_open = false;
                    cx.notify();
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_state_tracks_menu_and_about_occlusion() {
        let mut state = TitlebarState::default();
        assert!(!state.is_occluding());
        state.open_menu = Some(TitlebarMenu::Application);
        assert!(state.is_occluding());
        state.open_menu = None;
        state.about_open = true;
        assert!(state.is_occluding());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn windows_titlebar_hit_test_and_menu_dispatch_work() -> std::io::Result<()> {
        use gpui::{AppContext, Bounds, WindowBounds, WindowOptions};
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::{
            Foundation::{HWND, POINT},
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{
                HTCAPTION, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, PostMessageW, SendMessageW,
                WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
                WM_NCLBUTTONUP,
            },
        };

        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        std::fs::create_dir_all(&home)?;

        let (done, outcome) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                let bounds = Bounds::new(point(px(40.), px(40.)), size(px(1280.), px(820.)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(520.), px(600.))),
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("DeepSeek Harness".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    show: false,
                    focus: false,
                    ..Default::default()
                };
                let window = app
                    .open_window(options, |window, app| {
                        app.new(|cx| {
                            let mut view =
                                Conversation::with_location(Ok(home), Ok(workspace), cx);
                            view.main_window = Some(gpui::Window::window_handle(window));
                            view
                        })
                    })
                    .expect("open hidden conversation window");
                let resize = window
                    .update(app, |_, window, _| {
                        crate::conversation::react_host::hidden_window_size(window, bounds.size)
                    })
                    .unwrap();
                app.spawn(async move |cx| {
                    let result: std::io::Result<()> = async {
                        let draw_frame = |cx: &mut gpui::AsyncApp| -> std::io::Result<()> {
                            let handle: gpui::AnyWindowHandle = window.into();
                            handle
                                .update(cx, |_, window, app| {
                                    window.refresh();
                                    window.draw(app).clear();
                                })
                                .map_err(std::io::Error::other)
                        };
                        resize()?;
                        let executor = cx.background_executor().clone();
                        let wait = || executor.timer(std::time::Duration::from_millis(40));
                        wait().await;
                        draw_frame(cx)?;
                        wait().await;

                        let (hwnd, scale, vw) = window
                            .update(cx, |_, window, _| {
                                let RawWindowHandle::Win32(handle) =
                                    HasWindowHandle::window_handle(window).unwrap().as_raw()
                                else {
                                    unreachable!()
                                };
                                (
                                    handle.hwnd.get() as HWND,
                                    window.scale_factor(),
                                    f32::from(window.viewport_size().width),
                                )
                            })
                            .map_err(std::io::Error::other)?;

                        let client_to_screen_lparam = |lx: f32, ly: f32| -> isize {
                            let mut pt = POINT {
                                x: (lx * scale).round() as i32,
                                y: (ly * scale).round() as i32,
                            };
                            unsafe { ClientToScreen(hwnd, &mut pt) };
                            (u32::from(pt.x as u16) | (u32::from(pt.y as u16) << 16)) as isize
                        };
                        let client_lparam = |lx: f32, ly: f32| -> isize {
                            let x = (lx * scale).round() as i32;
                            let y = (ly * scale).round() as i32;
                            (u32::from(x as u16) | (u32::from(y as u16) << 16)) as isize
                        };
                        let check_hit = |actual: u32, expected: u32, label: &str| -> std::io::Result<()> {
                            if actual == expected {
                                Ok(())
                            } else {
                                Err(std::io::Error::other(format!(
                                    "{label} hit test: expected {expected}, got {actual} (vw={vw}, scale={scale})"
                                )))
                            }
                        };

                        // 1. Move to drag region (center of 40px titlebar) & verify WM_NCHITTEST == HTCAPTION.
                        unsafe {
                            PostMessageW(hwnd, WM_MOUSEMOVE, 0, client_lparam(vw * 0.5, 20.));
                        }
                        wait().await;
                        let hit = unsafe {
                            SendMessageW(
                                hwnd,
                                WM_NCHITTEST,
                                0,
                                client_to_screen_lparam(vw * 0.5, 20.),
                            )
                        };
                        check_hit(hit as u32, HTCAPTION, "drag spacer")?;

                        // 2. Verify caption buttons hit test to HTMINBUTTON / HTMAXBUTTON / HTCLOSE.
                        for (x, expected, name) in [
                            (vw - 46. * 2.5, HTMINBUTTON, "min"),
                            (vw - 46. * 1.5, HTMAXBUTTON, "max"),
                            (vw - 46. * 0.5, HTCLOSE, "close"),
                        ] {
                            unsafe { PostMessageW(hwnd, WM_MOUSEMOVE, 0, client_lparam(x, 20.)); }
                            wait().await;
                            let hit = unsafe {
                                SendMessageW(
                                    hwnd,
                                    WM_NCHITTEST,
                                    0,
                                    client_to_screen_lparam(x, 20.),
                                )
                            };
                            check_hit(hit as u32, expected, name)?;
                        }

                        // 3. Click Maximize button via NC messages and verify window maximizes once.
                        let max_lparam = client_to_screen_lparam(vw - 46. * 1.5, 20.);
                        unsafe {
                            PostMessageW(hwnd, WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, max_lparam);
                            PostMessageW(hwnd, WM_NCLBUTTONUP, HTMAXBUTTON as usize, max_lparam);
                        }
                        wait().await;
                        wait().await;
                        let maximized = window
                            .update(cx, |_, window, _| window.is_maximized())
                            .map_err(std::io::Error::other)?;
                        if !maximized {
                            return Err(std::io::Error::other(
                                "clicking maximize caption button should maximize",
                            ));
                        }

                        // Restore so bounds remain predictable.
                        unsafe {
                            let restored_lparam = client_to_screen_lparam(vw - 46. * 1.5, 20.);
                            PostMessageW(hwnd, WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, restored_lparam);
                            PostMessageW(hwnd, WM_NCLBUTTONUP, HTMAXBUTTON as usize, restored_lparam);
                        }
                        wait().await;

                        // 4. Focus composer, then click 应用 menu button -> opens menu; click outside -> closes menu.
                        window
                            .update(cx, |this, window, cx| {
                                let focus = this.composer.read(cx).focus_handle_ref().clone();
                                window.focus(&focus);
                            })
                            .map_err(std::io::Error::other)?;
                        wait().await;
                        let app_center = window
                            .update(cx, |this, _, _| this.titlebar.app_anchor.get())
                            .map_err(std::io::Error::other)?
                            .ok_or_else(|| std::io::Error::other("app menu anchor bounds"))?
                            .center();
                        let app_lp = client_lparam(f32::from(app_center.x), f32::from(app_center.y));
                        unsafe {
                            PostMessageW(hwnd, WM_MOUSEMOVE, 0, app_lp);
                            PostMessageW(hwnd, WM_LBUTTONDOWN, 1, app_lp);
                            PostMessageW(hwnd, WM_LBUTTONUP, 0, app_lp);
                        }
                        wait().await;
                        draw_frame(cx)?;
                        wait().await;
                        let (menu_state, composer_still_focused) = window
                            .update(cx, |this, window, cx| {
                                (
                                    this.titlebar.open_menu,
                                    this.composer.read(cx).focus_handle_ref().is_focused(window),
                                )
                            })
                            .map_err(std::io::Error::other)?;
                        if menu_state != Some(TitlebarMenu::Application) {
                            return Err(std::io::Error::other(format!(
                                "clicking 应用 should open menu, got {menu_state:?}"
                            )));
                        }
                        if !composer_still_focused {
                            return Err(std::io::Error::other(
                                "clicking titlebar menu must not steal composer focus",
                            ));
                        }

                        // Click outside popup to verify anchored_portal_at dismisses & repaints cleanly.
                        let out_lp = client_lparam(vw * 0.5, 500.);
                        unsafe {
                            PostMessageW(hwnd, WM_MOUSEMOVE, 0, out_lp);
                            PostMessageW(hwnd, WM_LBUTTONDOWN, 1, out_lp);
                            PostMessageW(hwnd, WM_LBUTTONUP, 0, out_lp);
                        }
                        wait().await;
                        let menu_after = window
                            .update(cx, |this, _, _| this.titlebar.open_menu)
                            .map_err(std::io::Error::other)?;
                        if menu_after.is_some() {
                            return Err(std::io::Error::other(format!(
                                "outside click should dismiss titlebar menu, got {menu_after:?}"
                            )));
                        }

                        Ok(())
                    }
                    .await;
                    let _ = done.send(result);
                    let _ = cx.update(|app| app.quit());
                })
                .detach();
            });
        outcome
            .recv()
            .unwrap_or_else(|err| Err(std::io::Error::other(err)))
    }
}
