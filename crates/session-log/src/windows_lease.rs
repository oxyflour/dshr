use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, absolute};
use std::ptr;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    CreateSemaphoreW, ReleaseSemaphore, WaitForSingleObject,
};

/// The Win32 semaphore held by a DSH-compatible session writer.
/// Keep it alive from before the first write until the last durable flush.
pub struct SessionWriteLease {
    semaphore: OwnedHandle,
}

impl SessionWriteLease {
    /// Acquire the lease for an existing session artifact directory without waiting.
    pub fn acquire(directory: &Path) -> io::Result<Self> {
        let lock_path = absolute(directory.join("session.lock"))?;
        let path = lock_path.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "session path is not Unicode")
        })?;
        // The locked Node backend hashes the lowercased absolute lock path as UTF-8.
        let digest = Sha256::digest(path.to_lowercase().as_bytes());
        let name: Vec<u16> = format!("Local\\dsh-session-lock-{digest:x}")
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: the name is NUL-terminated and both counts are valid.
        let raw = unsafe { CreateSemaphoreW(ptr::null(), 1, 1, name.as_ptr()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the returned handle is non-null and owned by this caller.
        let semaphore = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: the owned handle remains valid during this nonblocking wait.
        match unsafe { WaitForSingleObject(semaphore.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(Self { semaphore }),
            WAIT_TIMEOUT => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session already has a writer",
            )),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for SessionWriteLease {
    fn drop(&mut self) {
        // SAFETY: this lease consumed one permit and only this Drop returns it.
        unsafe { ReleaseSemaphore(self.semaphore.as_raw_handle(), 1, ptr::null_mut()) };
    }
}
