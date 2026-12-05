use std::{
    fs::{self, OpenOptions, TryLockError},
    io::{self, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

const STATE_FILE: &str = "workspace-session-state.json";
const SIDEBAR_FILE: &str = "sidebar-preferences.json";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum ArchiveFilter {
    #[default]
    Hide,
    Include,
    Only,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct SidebarPreferences {
    archive_filter: ArchiveFilter,
}

impl ArchiveFilter {
    pub(super) fn includes(self, archived: bool) -> bool {
        match self {
            Self::Hide => !archived,
            Self::Include => true,
            Self::Only => archived,
        }
    }

    pub(super) fn load(home: &Path) -> io::Result<Self> {
        match fs::read(home.join(SIDEBAR_FILE)) {
            Ok(bytes) => Ok(serde_json::from_slice::<SidebarPreferences>(&bytes)?.archive_filter),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn save(self, home: &Path) -> io::Result<()> {
        fs::create_dir_all(home)?;
        let mut staged = NamedTempFile::new_in(home)?;
        serde_json::to_writer(
            &mut staged,
            &SidebarPreferences {
                archive_filter: self,
            },
        )?;
        writeln!(staged)?;
        staged.as_file().sync_all()?;
        staged
            .persist(home.join(SIDEBAR_FILE))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WorkspaceState {
    revision: u64,
    archived_session_ids: Vec<String>,
    pinned_session_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionFlags {
    pub(super) revision: u64,
    pub(super) archived: bool,
    pub(super) pinned: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum WorkspaceAction {
    Archive,
    Unarchive,
    Pin,
    Unpin,
}

impl WorkspaceState {
    pub(super) fn load(home: &Path) -> io::Result<Self> {
        match fs::read(home.join(STATE_FILE)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn flags(&self, id: &str) -> SessionFlags {
        SessionFlags {
            revision: self.revision,
            archived: self.archived_session_ids.iter().any(|entry| entry == id),
            pinned: self.pin_position(id).is_some(),
        }
    }

    pub(super) fn pin_position(&self, id: &str) -> Option<usize> {
        self.pinned_session_ids.iter().position(|entry| entry == id)
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn archived_changed(&self, other: &Self) -> bool {
        self.archived_session_ids != other.archived_session_ids
    }

    pub(super) fn change(home: &Path, id: &str, action: WorkspaceAction) -> io::Result<Self> {
        fs::create_dir_all(home)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.join("workspace-session-state.lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "会话列表正在更新。")
            }
            TryLockError::Error(error) => error,
        })?;
        let mut state = Self::load(home)?;
        let flags = state.flags(id);
        match action {
            WorkspaceAction::Archive if !flags.archived => {
                state.archived_session_ids.push(id.to_owned());
                state.pinned_session_ids.retain(|entry| entry != id);
            }
            WorkspaceAction::Unarchive if flags.archived => {
                state.archived_session_ids.retain(|entry| entry != id)
            }
            WorkspaceAction::Pin if flags.archived => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "请先取消归档。",
                ));
            }
            WorkspaceAction::Pin if !flags.pinned => {
                state.pinned_session_ids.insert(0, id.to_owned())
            }
            WorkspaceAction::Unpin if flags.pinned => {
                state.pinned_session_ids.retain(|entry| entry != id)
            }
            _ => return Ok(state),
        }
        state.revision = state
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other("会话列表版本超出限制。"))?;
        let mut staged = NamedTempFile::new_in(home)?;
        serde_json::to_writer(&mut staged, &state)?;
        writeln!(staged)?;
        staged.as_file().sync_all()?;
        staged
            .persist(home.join(STATE_FILE))
            .map_err(|error| error.error)?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_archive_filter_reopens_without_changing_session_flags() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        assert_eq!(ArchiveFilter::load(path)?, ArchiveFilter::Hide);
        fs::write(path.join(SIDEBAR_FILE), "{}")?;
        assert_eq!(ArchiveFilter::load(path)?, ArchiveFilter::Hide);
        let state = WorkspaceState::change(path, "archived", WorkspaceAction::Archive)?;
        for (filter, expected) in [
            (ArchiveFilter::Only, [false, true]),
            (ArchiveFilter::Include, [true, true]),
            (ArchiveFilter::Hide, [true, false]),
        ] {
            filter.save(path)?;
            let reopened = ArchiveFilter::load(path)?;
            assert_eq!(reopened, filter);
            assert_eq!(
                [reopened.includes(false), reopened.includes(true)],
                expected
            );
            assert_eq!(
                WorkspaceState::load(path)?.flags("archived"),
                state.flags("archived")
            );
        }
        Ok(())
    }

    #[test]
    fn workspace_state_removes_pins_when_archiving_and_retains_order() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        WorkspaceState::change(path, "first", WorkspaceAction::Pin)?;
        let pinned = WorkspaceState::change(path, "second", WorkspaceAction::Pin)?;
        assert_eq!(pinned.pin_position("second"), Some(0));
        assert_eq!(pinned.pin_position("first"), Some(1));
        let archived = WorkspaceState::change(path, "second", WorkspaceAction::Archive)?;
        assert!(archived.flags("second").archived);
        assert!(!archived.flags("second").pinned);
        assert_eq!(archived.pin_position("first"), Some(0));
        let retried = WorkspaceState::change(path, "second", WorkspaceAction::Archive)?;
        assert_eq!(archived.flags("second"), retried.flags("second"));
        assert!(WorkspaceState::change(path, "second", WorkspaceAction::Pin).is_err());
        WorkspaceState::change(path, "second", WorkspaceAction::Unarchive)?;
        let reopened = WorkspaceState::load(path)?;
        assert!(!reopened.flags("second").archived);
        assert!(!reopened.flags("second").pinned);
        assert!(reopened.flags("first").pinned);
        Ok(())
    }
}
