use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

#[doc(hidden)]
pub mod relative;

pub fn supported_path(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(_, _))
        }
        Some(Component::RootDir) => false,
        _ => true,
    }
}

pub fn unprefixed(path: &Path) -> io::Result<PathBuf> {
    let text = path.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "search path must be Unicode")
    })?;
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{unc}")));
    }
    Ok(PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text)))
}

pub fn resolve_file_path(cwd: &Path, path: &Path) -> io::Result<PathBuf> {
    if !supported_path(path)
        || path.components().any(
            |part| matches!(part, Component::Normal(name) if name.to_string_lossy().contains(':')),
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsupported file path",
        ));
    }
    std::path::absolute(unprefixed(cwd)?.join(path))
}

pub fn physical_directory(requested: &Path) -> io::Result<PathBuf> {
    let physical = requested.canonicalize()?;
    if !physical.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "expected an existing directory",
        ));
    }
    let display = unprefixed(&physical)?;
    if relative::relative(&std::path::absolute(requested)?, &display)
        .is_none_or(|rest| !rest.as_os_str().is_empty())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "use the physical directory path {}; symlinked grants are not supported",
                serde_json::json!(display)
            ),
        ));
    }
    Ok(physical)
}

pub fn expand_home(requested: &str) -> PathBuf {
    if let Some(suffix) = requested.strip_prefix('~')
        && (suffix.is_empty() || suffix.starts_with(['/', '\\']))
        && let Some(home) = std::env::home_dir()
    {
        return home.join(suffix.trim_start_matches(['/', '\\']));
    }
    PathBuf::from(requested)
}

pub fn final_path(file: &File) -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 512];
    loop {
        // SAFETY: The borrowed file handle stays live and the buffer permits the specified write.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        } as usize;
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        if len < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..len])));
        }
        buffer.resize(len + 1, 0);
    }
}
