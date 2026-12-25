use std::{ffi::c_void, io, path::Path, ptr::null_mut, rc::Rc};

use gpui::{Bounds, Pixels, Window};
use raw_window_handle::RawWindowHandle;
use url::Url;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PERMISSION_STATE_DENY, CreateCoreWebView2EnvironmentWithOptions,
        ICoreWebView2, ICoreWebView2Controller,
    },
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, take_pwstr,
};
use windows_core_webview2::{HRESULT, PCWSTR, PWSTR};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GWL_STYLE, GetWindowLongW, HWND_TOP, SW_HIDE, SW_SHOWNA,
        SWP_NOACTIVATE, SetWindowLongW, SetWindowPos, ShowWindow, WS_CHILD, WS_CLIPCHILDREN,
        WS_CLIPSIBLINGS,
    },
};
use windows_webview2::Win32::Foundation::{HWND as WvHwnd, RECT};

const ERROR_FILE_NOT_FOUND_HRESULT: i32 = 0x8007_0002_u32 as i32;
const MISSING_RUNTIME_MESSAGE: &str =
    "未检测到 Microsoft Edge WebView2 运行时，无法在侧栏内嵌打开网页";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BrowserBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_webview2_error(err: &impl std::fmt::Display, hresult: Option<HRESULT>) -> String {
    if hresult.is_some_and(|hr| hr.0 == ERROR_FILE_NOT_FOUND_HRESULT) {
        return MISSING_RUNTIME_MESSAGE.to_owned();
    }
    let text = err.to_string();
    if text.contains("0x80070002") || text.contains("ERROR_FILE_NOT_FOUND") {
        MISSING_RUNTIME_MESSAGE.to_owned()
    } else {
        text
    }
}

fn webview2_io_error(err: windows_core_webview2::Error) -> io::Error {
    let hr = err.code();
    io::Error::other(format_webview2_error(&err, Some(hr)))
}

struct BrowserParent(HWND);

impl BrowserParent {
    fn new(parent: RawWindowHandle) -> io::Result<Self> {
        let RawWindowHandle::Win32(parent) = parent else {
            return Err(io::Error::other("侧栏需要 Win32 父窗口"));
        };
        let parent = parent.hwnd.get() as HWND;
        // SAFETY: GPUI owns this HWND on the current UI thread. Clip the
        // parent swap chain around the visible embedded browser window.
        let style = unsafe { GetWindowLongW(parent, GWL_STYLE) } as u32;
        if style == 0 {
            return Err(io::Error::last_os_error());
        }
        if style & WS_CLIPCHILDREN == 0
            && unsafe { SetWindowLongW(parent, GWL_STYLE, (style | WS_CLIPCHILDREN) as i32) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let class: Vec<_> = "STATIC\0".encode_utf16().collect();
        // SAFETY: GPUI owns the parent on this thread. The built-in STATIC
        // class gives us one clipping and visibility boundary for WebView2.
        let child = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                null_mut(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                parent,
                null_mut(),
                null_mut(),
                null_mut::<c_void>(),
            )
        };
        if child.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(child))
    }
}

impl Drop for BrowserParent {
    fn drop(&mut self) {
        // SAFETY: this is the original UI thread, and WebView2 is already closed.
        unsafe { DestroyWindow(self.0) };
    }
}

pub(crate) fn physical_bounds(bounds: Bounds<Pixels>, window: &Window) -> BrowserBounds {
    let scale = window.scale_factor();
    let physical = |value: Pixels| (f32::from(value) * scale).round() as i32;
    let x = physical(bounds.origin.x);
    let y = physical(bounds.origin.y);
    BrowserBounds {
        x,
        y,
        width: (physical(bounds.origin.x + bounds.size.width) - x).max(1),
        height: (physical(bounds.origin.y + bounds.size.height) - y).max(1),
    }
}

struct WebViewInner {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

/// A GPUI-owned native child hosting one unprivileged WebView2 instance.
/// No host objects, message bridges, or script injection are registered.
pub(crate) struct SidebarBrowser {
    inner: Option<WebViewInner>,
    parent: Rc<BrowserParent>,
    bounds: BrowserBounds,
    visible: bool,
    closed: bool,
}

impl SidebarBrowser {
    pub(crate) async fn start(
        parent: RawWindowHandle,
        bounds: BrowserBounds,
        url: &Url,
        profile: &Path,
    ) -> io::Result<Self> {
        if !external(url) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "只允许打开 HTTP 或 HTTPS 网页",
            ));
        }
        let parent = Rc::new(BrowserParent::new(parent)?);
        let profile_str = profile.to_string_lossy();
        let profile_w = wide_null(&profile_str);

        let (env_tx, env_rx) = async_channel::bounded(1);
        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                let outcome = result.and_then(|()| {
                    environment.ok_or_else(|| {
                        windows_core_webview2::Error::from(HRESULT(ERROR_FILE_NOT_FOUND_HRESULT))
                    })
                });
                let _ = env_tx.try_send(outcome);
                Ok(())
            },
        ));
        // SAFETY: Called on the UI thread with null-terminated UTF-16 profile path.
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(profile_w.as_ptr()),
                None,
                &env_handler,
            )
        }
        .map_err(webview2_io_error)?;

        let environment = env_rx
            .recv()
            .await
            .map_err(|_| io::Error::other("WebView2 环境初始化已取消"))?
            .map_err(webview2_io_error)?;

        let (ctrl_tx, ctrl_rx) = async_channel::bounded(1);
        let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let outcome = result.and_then(|()| {
                    controller.ok_or_else(|| {
                        windows_core_webview2::Error::from(windows_core_webview2::HRESULT(
                            -2147467259,
                        ))
                    })
                });
                let _ = ctrl_tx.try_send(outcome);
                Ok(())
            },
        ));
        // SAFETY: `parent.0` is kept alive by `Rc<BrowserParent>` across the await.
        unsafe { environment.CreateCoreWebView2Controller(WvHwnd(parent.0), &ctrl_handler) }
            .map_err(webview2_io_error)?;

        let controller = ctrl_rx
            .recv()
            .await
            .map_err(|_| io::Error::other("WebView2 控制器初始化已取消"))?
            .map_err(webview2_io_error)?;

        // SAFETY: Controller is alive on the owning UI thread.
        let webview = unsafe { controller.CoreWebView2() }.map_err(webview2_io_error)?;

        let mut token = 0_i64;
        let nav_handler = NavigationStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut raw = PWSTR::null();
                // SAFETY: `args` is valid for the duration of the callback.
                if unsafe { args.Uri(&mut raw) }.is_ok() {
                    let uri = take_pwstr(raw);
                    if !Url::parse(&uri).is_ok_and(|parsed| external(&parsed)) {
                        // SAFETY: Cancel non-HTTP(S) or credential-bearing navigation.
                        let _ = unsafe { args.SetCancel(true) };
                    }
                } else {
                    // SAFETY: Deny navigation if the target URI cannot be read.
                    let _ = unsafe { args.SetCancel(true) };
                }
            }
            Ok(())
        }));
        // SAFETY: Handler stays alive via COM refcount inside WebView2.
        unsafe { webview.add_NavigationStarting(&nav_handler, &mut token) }
            .map_err(webview2_io_error)?;

        let new_window_handler = NewWindowRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                // SAFETY: Deny popups and secondary windows.
                let _ = unsafe { args.SetHandled(true) };
            }
            Ok(())
        }));
        // SAFETY: Handler stays alive via COM refcount inside WebView2.
        unsafe { webview.add_NewWindowRequested(&new_window_handler, &mut token) }
            .map_err(webview2_io_error)?;

        let perm_handler = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                // SAFETY: Deny all browser permission requests for unprivileged web pages.
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
            }
            Ok(())
        }));
        // SAFETY: Handler stays alive via COM refcount inside WebView2.
        unsafe { webview.add_PermissionRequested(&perm_handler, &mut token) }
            .map_err(webview2_io_error)?;

        let sidebar = Self {
            inner: Some(WebViewInner {
                controller,
                webview,
            }),
            parent,
            bounds,
            visible: false,
            closed: false,
        };
        sidebar.position();
        if let Some(inner) = &sidebar.inner {
            // SAFETY: Controller starts hidden until `set_visible(true)`.
            let _ = unsafe { inner.controller.SetIsVisible(false) };
        }
        sidebar.navigate(url);
        Ok(sidebar)
    }

    fn position(&self) {
        let bounds = self.bounds;
        // SAFETY: the container is owned by this UI-thread state.
        unsafe {
            SetWindowPos(
                self.parent.0,
                HWND_TOP,
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                SWP_NOACTIVATE,
            );
        }
        if let Some(inner) = &self.inner {
            let rect = RECT {
                left: 0,
                top: 0,
                right: bounds.width,
                bottom: bounds.height,
            };
            // SAFETY: Controller is alive on the owning UI thread.
            let _ = unsafe { inner.controller.SetBounds(rect) };
        }
    }

    pub(crate) fn set_bounds(&mut self, bounds: BrowserBounds) {
        if self.bounds != bounds {
            self.bounds = bounds;
            self.position();
        }
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            // SAFETY: the container is owned by this UI-thread state.
            unsafe { ShowWindow(self.parent.0, if visible { SW_SHOWNA } else { SW_HIDE }) };
            if let Some(inner) = &self.inner {
                // SAFETY: Controller is alive on the owning UI thread.
                let _ = unsafe { inner.controller.SetIsVisible(visible) };
            }
        }
    }

    pub(crate) fn navigate(&self, url: &Url) {
        if !external(url) {
            return;
        }
        if let Some(inner) = &self.inner {
            let target = wide_null(url.as_str());
            // SAFETY: `target` is null-terminated UTF-16 and lives for the call.
            let _ = unsafe { inner.webview.Navigate(PCWSTR(target.as_ptr())) };
        }
    }

    pub(crate) fn go_back(&self) {
        if let Some(inner) = &self.inner {
            // SAFETY: WebView2 is alive on the owning UI thread.
            let _ = unsafe { inner.webview.GoBack() };
        }
    }

    pub(crate) fn go_forward(&self) {
        if let Some(inner) = &self.inner {
            // SAFETY: WebView2 is alive on the owning UI thread.
            let _ = unsafe { inner.webview.GoForward() };
        }
    }

    pub(crate) fn reload(&self) {
        if let Some(inner) = &self.inner {
            // SAFETY: WebView2 is alive on the owning UI thread.
            let _ = unsafe { inner.webview.Reload() };
        }
    }

    pub(crate) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.visible = false;
        if let Some(inner) = self.inner.take() {
            // SAFETY: Close and release WebView2 before destroying the child HWND.
            let _ = unsafe { inner.controller.SetIsVisible(false) };
            let _ = unsafe { inner.controller.Close() };
            drop(inner);
        }
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed
    }
}

impl Drop for SidebarBrowser {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) fn external(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_runtime_error_is_localized() {
        let missing = HRESULT(ERROR_FILE_NOT_FOUND_HRESULT);
        assert_eq!(
            format_webview2_error(&"missing", Some(missing)),
            MISSING_RUNTIME_MESSAGE
        );
        assert_eq!(
            format_webview2_error(&"CreateCoreWebView2Environment failed: 0x80070002", None),
            MISSING_RUNTIME_MESSAGE
        );
        assert_eq!(
            format_webview2_error(&"other error", Some(HRESULT(-2147467259))),
            "other error"
        );
    }

    #[test]
    fn external_url_policy_allows_only_plain_http_and_https() {
        assert!(external(&Url::parse("https://example.org/docs").unwrap()));
        assert!(external(&Url::parse("http://127.0.0.1:8080/").unwrap()));
        for denied in [
            "file:///C:/Windows/System32",
            "javascript:alert(1)",
            "data:text/html,hi",
            "https://user:pass@example.org/",
            "https://user@example.org/",
        ] {
            assert!(!external(&Url::parse(denied).unwrap()), "{denied}");
        }
    }
}
