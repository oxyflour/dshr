use std::io;
use std::path::{Path, PathBuf};

use dshr_agent_core::{Cancellation, Session};

pub(crate) fn resolve_home(configured: Option<PathBuf>, default: &str) -> io::Result<PathBuf> {
    let home = std::env::home_dir().ok_or_else(|| io::Error::other("user home is unavailable"))?;
    let path = configured
        .filter(|path| !path.to_string_lossy().trim().is_empty())
        .unwrap_or_else(|| home.join(default));
    if let Ok(suffix) = path.strip_prefix("~") {
        return std::path::absolute(home.join(suffix));
    }
    std::path::absolute(path)
}

pub(crate) fn working_directory(session: &Session) -> io::Result<PathBuf> {
    let mut current = session.workspace();
    if let Some(recorded) = session.recorded_working_directory()? {
        let workspace = session.workspace().canonicalize()?;
        let unrestricted = session.sandbox_mode()? == dshr_agent_core::SandboxMode::FullAccess;
        if recorded.canonicalize().is_ok_and(|directory| {
            (unrestricted || directory.starts_with(&workspace)) && directory.is_dir()
        }) {
            current = recorded;
        }
    }
    std::path::absolute(current)
}

pub(crate) fn project_root(
    cwd: &Path,
    markers: &[impl AsRef<Path>],
    cancel: &Cancellation,
) -> io::Result<(PathBuf, Option<PathBuf>)> {
    for current in cwd.ancestors() {
        for name in markers {
            cancel.check()?;
            let marker = current.join(name);
            match marker.try_exists() {
                Ok(true) => return Ok((current.to_owned(), Some(marker))),
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::NotADirectory => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok((cwd.to_owned(), None))
}
