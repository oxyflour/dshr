use std::{
    cell::Cell,
    ffi::c_void,
    io,
    num::NonZeroIsize,
    path::Path,
    ptr::null_mut,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::{BackgroundExecutor, Bounds, ForegroundExecutor, Pixels, Task, Window};
use kurogane::{AppInstance, BrowserBounds, BrowserHandle, NavigationDecision, NewWindowDecision};
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use url::Url;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GWL_STYLE, GetWindowLongW, HWND_TOP, SW_HIDE, SW_SHOWNA,
        SWP_NOACTIVATE, SetWindowLongW, SetWindowPos, ShowWindow, WS_CHILD, WS_CLIPCHILDREN,
        WS_CLIPSIBLINGS,
    },
};

const MAX_PUMP_DELAY: Duration = Duration::from_millis(33);

/// CEF re-executes this binary for Chromium subprocesses. Run this before GPUI
/// or any DSH host can start in a helper process.
pub(crate) fn dispatch_helper() -> ! {
    if let Err(error) = kurogane::App::url("about:blank").start_embedded() {
        eprintln!("dshr: Chromium helper: {error}");
    }
    std::process::exit(1);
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
        // class gives us one clipping and visibility boundary for CEF.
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

impl HasWindowHandle for BrowserParent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        let raw = Win32WindowHandle::new(hwnd);
        // SAFETY: the borrow is bounded by the owner of the HWND.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) })
    }
}

impl Drop for BrowserParent {
    fn drop(&mut self) {
        // SAFETY: this is the original UI thread, and CEF is already closed.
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

/// A GPUI-owned native child and one CEF browser. The pump holds the child
/// window until CEF acknowledges closing the browser.
pub(crate) struct SidebarBrowser {
    runtime: Rc<AppInstance>,
    browser: BrowserHandle,
    parent: Rc<BrowserParent>,
    bounds: BrowserBounds,
    visible: bool,
    closed: Rc<Cell<bool>>,
    _pump: Task<()>,
}

impl SidebarBrowser {
    pub(crate) fn start(
        parent: RawWindowHandle,
        bounds: BrowserBounds,
        url: &Url,
        profile: &Path,
        configure: impl FnOnce(kurogane::App) -> kurogane::App,
        foreground: &ForegroundExecutor,
        clock: BackgroundExecutor,
    ) -> io::Result<Self> {
        let parent = Rc::new(BrowserParent::new(parent)?);
        let (wake, notifications) = async_channel::bounded(1);
        let deadline = Arc::new(Mutex::new(None::<Instant>));
        let requested = Arc::clone(&deadline);
        let app = kurogane::App::url(url.as_str())
            .profile_dir(profile)
            .on_new_window(|_, _| NewWindowDecision::Deny)
            .on_navigation(move |request, _| {
                if Url::parse(request.url()).is_ok_and(|url| external(&url)) {
                    NavigationDecision::Allow
                } else {
                    NavigationDecision::Deny
                }
            })
            .scheduler(move |request| {
                let due = request.deadline(Instant::now());
                if let Ok(mut next) = requested.lock() {
                    *next = Some(next.map_or(due, |previous| previous.min(due)));
                }
                let _ = wake.try_send(());
            });
        let runtime = Rc::new(configure(app).start_embedded().map_err(io::Error::other)?);
        let browser = runtime
            .create_child_browser(&*parent, Self::content_bounds(bounds), url.as_str())
            .map_err(io::Error::other)?;
        let pump_runtime = Rc::clone(&runtime);
        let pump_parent = Rc::clone(&parent);
        let closed = Rc::new(Cell::new(false));
        let pump_closed = Rc::clone(&closed);
        let pump = foreground.spawn(async move {
            let mut next = Instant::now();
            while !pump_runtime.should_shutdown() {
                if let Some(request) = deadline.lock().ok().and_then(|mut value| value.take()) {
                    next = next.min(request);
                }
                let now = Instant::now();
                if now >= next {
                    next = now + MAX_PUMP_DELAY;
                    pump_runtime.pump();
                } else {
                    futures_lite::future::race(
                        async {
                            let _ = notifications.recv().await;
                        },
                        clock.timer(next - now),
                    )
                    .await;
                }
            }
            pump_runtime.shutdown();
            pump_closed.set(true);
            drop(pump_parent);
        });
        let sidebar = Self {
            runtime,
            browser,
            parent,
            bounds,
            visible: false,
            closed,
            _pump: pump,
        };
        sidebar.position();
        Ok(sidebar)
    }

    fn content_bounds(bounds: BrowserBounds) -> BrowserBounds {
        BrowserBounds {
            x: 0,
            y: 0,
            ..bounds
        }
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
        self.browser.set_bounds(Self::content_bounds(bounds));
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
        }
    }

    pub(crate) fn browser(&self) -> &BrowserHandle {
        &self.browser
    }

    pub(crate) fn browser_count(&self) -> usize {
        self.runtime.handle().browser_count()
    }

    pub(crate) fn close(&self) {
        self.browser.close(true);
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed.get()
    }
}

pub(crate) fn external(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}
