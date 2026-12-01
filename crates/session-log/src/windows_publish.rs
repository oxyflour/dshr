use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

pub(crate) fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "session directory is not a directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "session directory has no existing ancestor",
        )
    })?;
    ensure_directory(parent)?;
    let (staged, ()) = reserve(parent, |path| fs::create_dir(path))?;
    match publish(&staged, path, MOVEFILE_WRITE_THROUGH) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_dir(staged);
            if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() {
                return Ok(());
            }
            Err(error)
        }
    }
}

pub(crate) fn publish_file(path: &Path, directory: &Path, contents: &[u8]) -> io::Result<File> {
    stage_file(
        path,
        directory,
        MOVEFILE_WRITE_THROUGH,
        |file| file.write_all(contents),
        || Ok(()),
    )
}

/// Commit a complete repaired log with one same-directory replacement.
pub(crate) fn replace_file(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    check_original: impl FnOnce() -> io::Result<()>,
) -> io::Result<File> {
    let directory = path.parent().expect("repair path has a directory");
    stage_file(
        path,
        directory,
        MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        write,
        check_original,
    )
}

fn stage_file(
    path: &Path,
    directory: &Path,
    flags: u32,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<File> {
    let (staged, mut file) = reserve(directory, |path| {
        OpenOptions::new().create_new(true).write(true).open(path)
    })?;
    let result = write(&mut file)
        .and_then(|()| file.sync_all())
        .and_then(|()| check())
        .and_then(|()| publish(&staged, path, flags));
    if let Err(error) = result {
        drop(file);
        let _ = fs::remove_file(staged);
        return Err(error);
    }
    Ok(file)
}

fn reserve<T>(parent: &Path, create: impl Fn(&Path) -> io::Result<T>) -> io::Result<(PathBuf, T)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".dshr-{}-{index}.tmp", std::process::id()));
        match create(&path) {
            Ok(entry) => return Ok((path, entry)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
}

fn publish(staged: &Path, destination: &Path, flags: u32) -> io::Result<()> {
    let existing_parent = staged
        .parent()
        .expect("staging path has a parent")
        .canonicalize()?;
    let wide = |path: &Path| {
        existing_parent
            .join(path.file_name().expect("publication path has a name"))
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let staged = wide(staged);
    let destination = wide(destination);
    // SAFETY: both paths are NUL-terminated and valid throughout the call.
    if unsafe { MoveFileExW(staged.as_ptr(), destination.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
