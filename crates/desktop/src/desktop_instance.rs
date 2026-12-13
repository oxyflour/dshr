//! Only the owner of a desktop home may initialize GPUI and its Core.
use std::{
    fs::{self, File, TryLockError},
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    time::{Duration, Instant},
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::{
        EnumWindows, GetPropW, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
        SetPropW, ShowWindowAsync,
    },
};

fn lock_file(home: &Path) -> io::Result<File> {
    fs::create_dir_all(home)?;
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("desktop-instance.lock"))
}

// The property only locates the window. The kernel file lock decides ownership,
// including when a second launch races startup or the previous owner crashed.
fn property(home: &Path) -> io::Result<Vec<u16>> {
    let mut hash = Sha256::new();
    for word in home.canonicalize()?.as_os_str().encode_wide() {
        hash.update(word.to_le_bytes());
    }
    Ok(format!("DSHR.Primary.{:x}\0", hash.finalize())
        .encode_utf16()
        .collect())
}

pub(super) fn run() -> io::Result<()> {
    let home = super::conversation::data_home()?;
    let lease = lock_file(&home)?;
    let key = property(&home)?;
    let started = Instant::now();
    loop {
        match lease.try_lock() {
            Ok(()) => {
                super::run_desktop(Some(WindowKey(key)));
                return Ok(());
            }
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) => {}
        }
        let mut search = Search {
            key: &key,
            found: false,
        };
        // SAFETY: EnumWindows invokes visit synchronously on this thread.
        unsafe { EnumWindows(Some(visit), std::ptr::from_mut(&mut search) as LPARAM) };
        if search.found {
            return Ok(());
        }
        if started.elapsed() >= Duration::from_secs(10) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "已有桌面实例未就绪",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Search<'a> {
    key: &'a [u16],
    found: bool,
}

unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
    // SAFETY: data borrows the caller's Search and key is NUL terminated.
    let search = unsafe { &mut *(data as *mut Search<'_>) };
    unsafe {
        if IsWindowVisible(hwnd) == 0 || GetPropW(hwnd, search.key.as_ptr()).is_null() {
            return 1;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        // Windows may flash the taskbar instead if foreground access is denied.
        SetForegroundWindow(hwnd);
    }
    search.found = true;
    0
}

pub(super) struct WindowKey(Vec<u16>);

pub(super) fn publish(window: &gpui::Window, key: &WindowKey) -> io::Result<()> {
    let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window)
        .map_err(|_| io::Error::other("无法获取桌面窗口"))?
        .as_raw()
    else {
        return Err(io::Error::other("桌面窗口缺少 Windows 句柄"));
    };
    let hwnd = handle.hwnd.get() as HWND;
    // SAFETY: the window is live and the property is a NUL-terminated name.
    if unsafe { SetPropW(hwnd, key.0.as_ptr(), hwnd) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_follows_home_and_releases_without_deleting_file() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("one");
        let other = root.path().join("two");
        let first = lock_file(&home)?;
        first.try_lock()?;
        let next = lock_file(&home.join("."))?;
        assert!(matches!(next.try_lock(), Err(TryLockError::WouldBlock)));
        let independent = lock_file(&other)?;
        independent.try_lock()?;
        assert_ne!(property(&home)?, property(&other)?);
        assert_eq!(property(&home)?, property(&home.join("."))?);
        drop(first);
        next.try_lock()?;
        Ok(())
    }
}
