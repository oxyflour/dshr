use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use dshr_agent_core::{SandboxMode, Session};
pub(crate) use dshr_agent_core::win_file::unprefixed;
use dshr_agent_core::win_file::{
    physical_directory, relative::relative, resolve_file_path, supported_path,
};

use super::{Failure, read::FsFailure};

pub(super) const REPARSE_POINT: u32 = 0x400;

pub(super) struct SearchDirectory {
    workspace: PathBuf,
    pub(super) cwd: PathBuf,
    file_roots: Vec<PathBuf>,
    unrestricted: bool,
}

impl SearchDirectory {
    pub(super) fn at(workspace: &Path, cwd: &Path, unrestricted: bool) -> io::Result<Self> {
        let workspace = workspace.canonicalize()?;
        if !workspace.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "the workspace is not a directory",
            ));
        }
        Ok(Self {
            workspace,
            cwd: cwd.to_owned(),
            file_roots: Vec::new(),
            unrestricted,
        })
    }

    pub(super) fn read(session: &mut Session) -> Result<Self, Failure> {
        let unrestricted = session.sandbox_mode().map_err(Failure::io)? == SandboxMode::FullAccess;
        let workspace = session.workspace().canonicalize().map_err(|error| {
            Failure::search(format!("cannot resolve session workspace: {error}"))
        })?;
        if !workspace.is_dir() {
            return Err(Failure::search("the original workspace is unavailable"));
        }
        let Some(recorded) = session.recorded_working_directory().map_err(Failure::io)? else {
            return Ok(Self {
                cwd: workspace.clone(),
                workspace,
                file_roots: Vec::new(),
                unrestricted,
            });
        };
        match recorded.canonicalize() {
            Ok(cwd) => {
                if !unrestricted {
                    within(&workspace, &cwd)?;
                }
                if cwd.is_dir() {
                    return Ok(Self {
                        workspace,
                        cwd,
                        file_roots: Vec::new(),
                        unrestricted,
                    });
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let ancestor = existing_ancestor(recorded)?;
                if !unrestricted {
                    within(&workspace, &ancestor)?;
                }
            }
            Err(error) => return Err(Failure::io(error)),
        }
        session.restore_workspace_directory().map_err(Failure::io)?;
        Ok(Self {
            cwd: workspace.clone(),
            workspace,
            file_roots: Vec::new(),
            unrestricted,
        })
    }

    pub(super) fn add_file_roots(
        &mut self,
        roots: &[PathBuf],
        writing: bool,
    ) -> Result<(), FsFailure> {
        for requested in roots {
            match physical_directory(requested) {
                Ok(root) => self.file_roots.push(root),
                Err(error) if writing => {
                    return Err(FsFailure::new(
                        "SANDBOX_INVALID_ROOT",
                        format!(
                            "Invalid additional writable directory {}: {error}",
                            serde_json::json!(requested)
                        ),
                    ));
                }
                Err(_) => (),
            }
        }
        Ok(())
    }

    pub(super) fn mutation_root(&self, target: &Path) -> io::Result<Option<(PathBuf, PathBuf)>> {
        for root in std::iter::once(&self.workspace).chain(&self.file_roots) {
            if let Some(path) = relative(&unprefixed(root)?, target) {
                return Ok(Some((root.to_path_buf(), path)));
            }
        }
        if self.unrestricted {
            for ancestor in target.ancestors().skip(1) {
                match ancestor.canonicalize() {
                    Ok(canon) => {
                        if !canon.is_dir() {
                            return Err(io::Error::new(
                                io::ErrorKind::NotADirectory,
                                "parent path is not a directory",
                            ));
                        }
                        let rel = target
                            .strip_prefix(ancestor)
                            .map_err(|_| {
                                io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "failed to derive relative path",
                                )
                            })?
                            .to_path_buf();
                        return Ok(Some((canon, rel)));
                    }
                    Err(error) if missing(&error) => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(None)
    }

    pub(super) fn workspace_root(&self) -> &Path {
        &self.workspace
    }

    pub(super) fn target(&self, path: &Path) -> Result<PathBuf, Failure> {
        if !supported_path(path) {
            return Err(Failure::outside());
        }
        let target = self.cwd.join(path);
        let canonical = target.canonicalize().map_err(|error| {
            Failure::search(format!(
                "cannot resolve search path {:?}: {error}",
                path.display()
            ))
        })?;
        if !self.unrestricted {
            within(&self.workspace, &canonical)?;
        }
        if let Ok(relative) = canonical.strip_prefix(&self.cwd) {
            if relative.as_os_str().is_empty() {
                return Ok(PathBuf::from("."));
            }
            return Ok(spelled_relative(path, relative.to_path_buf()));
        }
        if path.is_absolute() {
            return unprefixed(&canonical).map_err(Failure::io);
        }
        let shared = self
            .cwd
            .components()
            .zip(canonical.components())
            .take_while(|(left, right)| left == right)
            .count();
        let mut relative = PathBuf::new();
        for _ in self.cwd.components().skip(shared) {
            relative.push("..");
        }
        relative.extend(canonical.components().skip(shared));
        Ok(spelled_relative(path, relative))
    }

    pub(super) fn file_target(&self, path: &Path) -> io::Result<(PathBuf, Option<PathBuf>)> {
        let display = self.file_path(path)?;
        let checked = match display.canonicalize() {
            Ok(path) => Some(path),
            Err(error) if missing(&error) => None,
            Err(error) => return Err(error),
        };
        let boundary = match &checked {
            Some(path) => path.clone(),
            None => existing_ancestor(&display)
                .map_err(|failure| io::Error::new(io::ErrorKind::PermissionDenied, failure.text))?,
        };
        if !self.unrestricted
            && let Err(failure) = within(&self.workspace, &boundary)
            && !self
                .file_roots
                .iter()
                .any(|root| within(root, &boundary).is_ok())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                failure.text,
            ));
        }
        Ok((display, checked))
    }

    pub(super) fn file_path(&self, path: &Path) -> io::Result<PathBuf> {
        resolve_file_path(&self.cwd, path)
    }
}

pub(super) fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn spelled_relative(request: &Path, relative: PathBuf) -> PathBuf {
    let spelled = request.strip_prefix(".").unwrap_or(request);
    if spelled == relative {
        request.to_path_buf()
    } else {
        relative
    }
}

fn existing_ancestor(path: &Path) -> Result<PathBuf, Failure> {
    for ancestor in path.ancestors().skip(1) {
        match ancestor.canonicalize() {
            Ok(ancestor) => return Ok(ancestor),
            Err(error) if missing(&error) => {}
            Err(error) => return Err(Failure::io(error)),
        }
    }
    Err(Failure::outside())
}

fn within(workspace: &Path, path: &Path) -> Result<(), Failure> {
    let relative = path
        .strip_prefix(workspace)
        .map_err(|_| Failure::outside())?;
    let mut current = workspace.to_path_buf();
    for component in relative {
        current.push(component);
        if current
            .symlink_metadata()
            .map_err(Failure::io)?
            .file_attributes()
            & REPARSE_POINT
            != 0
        {
            return Err(Failure::outside());
        }
    }
    Ok(())
}
