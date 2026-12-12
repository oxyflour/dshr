use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

const STATE_FILE: &str = "workspace-session-state.json";
const SIDEBAR_FILE: &str = "sidebar-preferences.json";
const FOLDERS_FILE: &str = "desktop-workspaces.json";

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct WorkspaceFolders {
    pub(super) selected: Option<PathBuf>,
    pub(super) paths: Vec<PathBuf>,
    expansion: Vec<(PathBuf, bool)>,
    manual_order: bool,
}

impl WorkspaceFolders {
    pub(super) fn load(home: &Path) -> io::Result<Self> {
        match fs::read(home.join(FOLDERS_FILE)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn remember(&mut self, path: &Path) {
        if !self.paths.iter().any(|entry| same_workspace(entry, path)) {
            self.paths.push(path.to_owned());
        }
    }

    pub(super) fn save_selection(
        home: &Path,
        previous: Option<&Path>,
        workspace: &Path,
    ) -> io::Result<Self> {
        Self::update(home, |folders| {
            if let Some(previous) = previous {
                folders.remember(previous);
                if folders.expanded(previous).is_none() {
                    folders.set_expanded(previous, true);
                }
            }
            folders.remember(workspace);
            folders.selected = Some(workspace.to_owned());
        })
    }

    pub(super) fn expanded(&self, path: &Path) -> Option<bool> {
        self.expansion
            .iter()
            .find_map(|(entry, expanded)| same_workspace(entry, path).then_some(*expanded))
    }

    fn set_expanded(&mut self, path: &Path, expanded: bool) {
        self.expansion
            .retain(|(entry, _)| !same_workspace(entry, path));
        self.expansion.push((path.to_owned(), expanded));
    }

    pub(super) fn save_expansion(home: &Path, path: &Path, expanded: bool) -> io::Result<Self> {
        Self::update(home, |folders| folders.set_expanded(path, expanded))
    }

    pub(super) fn order_paths(&self, paths: &mut [PathBuf]) {
        if !self.manual_order {
            paths.sort_by(alphabetical_paths);
        }
    }

    pub(super) fn insert_before(
        home: &Path, visible: &[PathBuf], source: &Path, before: Option<&Path>,
    ) -> io::Result<Self> {
        Self::update(home, |folders| {
            for path in visible { folders.remember(path); }
            if !folders.manual_order { folders.paths.sort_by(alphabetical_paths); }
            let Some(from) = folders.paths.iter().position(|path| same_workspace(path, source)) else { return; };
            if before.is_some_and(|path| same_workspace(path, source)) { return; }
            let source = folders.paths.remove(from);
            let to = before.and_then(|anchor| folders.paths.iter().position(|path| same_workspace(path, anchor)))
                .unwrap_or(folders.paths.len());
            folders.paths.insert(to, source);
            folders.manual_order = true;
        })
    }

    fn update(home: &Path, update: impl FnOnce(&mut Self)) -> io::Result<Self> {
        fs::create_dir_all(home)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.join("desktop-workspaces.lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "工作区列表正在更新。")
            }
            TryLockError::Error(error) => error,
        })?;
        let mut folders = Self::load(home)?;
        update(&mut folders);
        let mut staged = NamedTempFile::new_in(home)?;
        serde_json::to_writer(&mut staged, &folders)?;
        writeln!(staged)?;
        staged.as_file().sync_all()?;
        staged
            .persist(home.join(FOLDERS_FILE))
            .map_err(|error| error.error)?;
        Ok(folders)
    }
}

fn alphabetical_paths(left: &PathBuf, right: &PathBuf) -> std::cmp::Ordering {
    left.file_name().cmp(&right.file_name()).then_with(|| left.cmp(right))
}

pub(super) fn same_workspace(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    #[cfg(windows)]
    if let (Ok(left), Ok(right)) = (
        dshr_agent_core::win_file::unprefixed(left),
        dshr_agent_core::win_file::unprefixed(right),
    ) {
        return dshr_agent_core::win_file::relative::relative(&left, &right)
            .is_some_and(|rest| rest.as_os_str().is_empty());
    }
    false
}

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
pub(super) struct SidebarPreferences {
    pub(super) archive_filter: ArchiveFilter,
    #[serde(flatten)]
    pub(super) view: WorkspaceView,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct WorkspaceView {
    pub(super) group_by: WorkspaceGrouping,
    pub(super) order_by: WorkspaceOrder,
    pub(super) session_order_by_account: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WorkspaceGrouping {
    #[default]
    Workspace,
    WorkspaceTree,
    Flat,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum WorkspaceOrder {
    #[default]
    Updated,
    Manual,
}

impl ArchiveFilter {
    pub(super) fn includes(self, archived: bool) -> bool {
        match self {
            Self::Hide => !archived,
            Self::Include => true,
            Self::Only => archived,
        }
    }

    #[cfg(test)]
    pub(super) fn load(home: &Path) -> io::Result<Self> {
        Ok(SidebarPreferences::load(home)?.archive_filter)
    }

    pub(super) fn save(self, home: &Path) -> io::Result<()> {
        SidebarPreferences::update(home, |prefs| prefs.archive_filter = self)
    }
}

impl SidebarPreferences {
    pub(super) fn load(home: &Path) -> io::Result<Self> {
        match fs::read(home.join(SIDEBAR_FILE)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn save_view(home: &Path, view: WorkspaceView) -> io::Result<()> {
        Self::update(home, |prefs| prefs.view = view)
    }

    fn update(home: &Path, change: impl FnOnce(&mut Self)) -> io::Result<()> {
        fs::create_dir_all(home)?;
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(home.join("sidebar-preferences.lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(io::ErrorKind::WouldBlock, "侧栏视图正在更新。"),
            TryLockError::Error(error) => error,
        })?;
        let mut prefs = Self::load(home)?;
        change(&mut prefs);
        let mut staged = NamedTempFile::new_in(home)?;
        serde_json::to_writer(&mut staged, &prefs)?;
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
    fn workspace_drag_order_survives_reopen_and_later_selection() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let a = home.path().join("Alpha");
        let b = home.path().join("Beta");
        let c = home.path().join("Gamma");
        let visible = [a.clone(), b.clone(), c.clone()];
        WorkspaceFolders::save_selection(home.path(), Some(&a), &b)?;
        WorkspaceFolders::save_expansion(home.path(), &a, false)?;
        WorkspaceFolders::insert_before(home.path(), &visible, &c, Some(&a))?;
        WorkspaceFolders::save_selection(home.path(), Some(&b), &a)?;
        let folders = WorkspaceFolders::load(home.path())?;
        assert_eq!(folders.paths, [c, a.clone(), b]);
        assert_eq!(folders.selected.as_deref(), Some(a.as_path()));
        assert_eq!(folders.expanded(&a), Some(false));
        Ok(())
    }

    #[test]
    fn sidebar_filter_and_manual_view_preserve_each_others_preferences() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        fs::write(home.path().join(SIDEBAR_FILE), br#"{"archiveFilter":"only"}"#)?;
        assert_eq!(SidebarPreferences::load(home.path())?.view, WorkspaceView::default());
        let view = WorkspaceView { group_by: WorkspaceGrouping::WorkspaceTree, order_by: WorkspaceOrder::Manual,
            session_order_by_account: BTreeMap::from([("C:/work".into(), vec!["second".into(), "first".into()])]) };
        SidebarPreferences::save_view(home.path(), view.clone())?;
        assert_eq!(ArchiveFilter::load(home.path())?, ArchiveFilter::Only);
        ArchiveFilter::Include.save(home.path())?;
        let reopened = SidebarPreferences::load(home.path())?;
        assert_eq!(reopened.archive_filter, ArchiveFilter::Include);
        assert_eq!(reopened.view, view);
        Ok(())
    }

    #[test]
    fn selecting_folders_persists_empty_workspaces_and_active_selection() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let alpha = home.path().join("Workspace Alpha");
        let beta = home.path().join("Workspace Beta");
        WorkspaceFolders::save_selection(home.path(), Some(&alpha), &beta)?;
        WorkspaceFolders::save_expansion(home.path(), &beta, false)?;
        WorkspaceFolders::save_selection(home.path(), Some(&beta), &alpha)?;
        let reopened = WorkspaceFolders::load(home.path())?;
        assert_eq!(reopened.expanded(&alpha), Some(true));
        assert_eq!(reopened.expanded(&beta), Some(false));
        assert_eq!(reopened.paths, [alpha.clone(), beta]);
        assert_eq!(reopened.selected, Some(alpha));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_workspaces_match_case_and_extended_path_aliases() {
        assert!(same_workspace(
            Path::new(r"C:\Projects\Alpha"),
            Path::new(r"\\?\c:\projects\ALPHA")
        ));
        assert!(!same_workspace(
            Path::new(r"C:\Projects\Alpha"),
            Path::new(r"C:\Projects\Alpha\nested")
        ));
    }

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
