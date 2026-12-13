//! Read regular workspace files from an open handle. The renderer supplies
//! a display path, never an authority to read a different session's files.
use super::{FileReply, FileRequest};
use dshr_agent_core::{
    Cancellation,
    win_file::{self, relative},
};
use serde_json::json;
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};

const PAGE_BYTES: usize = 2 * 1024 * 1024;
const PAGE_LINES: u64 = 5000;
const FILE_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) enum Access {
    File,
    Application,
    Changes,
}

// The file or event itself must still be authorized by the caller. Keep the
// shared runtime leased through dispatch, including any native application call.
pub(crate) async fn authorize(
    home: &Path,
    access: Access,
    cancel: &Cancellation,
) -> io::Result<Option<dshr_plugin_host::DesktopRegistrations>> {
    cancel.check()?;
    let mut services = vec![("workspace", "@deepseek-ai/dsh-workspace")];
    match access {
        Access::File => services.push(("workspace-files", "@deepseek-ai/dsh-api-workspace-files")),
        Access::Application => services.extend([
            (
                "session-controller",
                "@deepseek-ai/dsh-api-session-controller",
            ),
            ("open-in-app", "@deepseek-ai/dsh-host-open-in-app"),
        ]),
        Access::Changes => {
            services.push(("workspace-changes", "@deepseek-ai/dsh-workspace-changes"))
        }
    }
    if crate::stock_turn::registrations_unchanged(home, &services) {
        return Ok(None);
    }
    let executable = crate::compatibility_host::desktop_installation()?;
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
        result = async {
            let lease = dshr_plugin_host::DesktopRegistrations::open(dshr_agent_core::plugin_runtime(), &executable, home).await?;
            lease.require(&services).await?;
            Ok(Some(lease))
        } => result,
    }
}

fn target(root: &Path, path: &str) -> Option<PathBuf> {
    let base = win_file::unprefixed(root).ok()?;
    let full = win_file::resolve_file_path(&base, Path::new(path)).ok()?;
    relative::relative(&base, &full)?;
    Some(full)
}

fn failure(code: &str, message: String, path: &str) -> FileReply {
    FileReply::Result(
        json!({"ok":false,"error":{"code":format!("workspace-file/{code}"),"message":message,"details":{"path":path}}}),
    )
}

pub(crate) fn read(
    action: FileRequest,
    workspace: &Path,
    path: &str,
    expected: Option<&Path>,
    cancel: &Cancellation,
) -> io::Result<FileReply> {
    cancel.check()?;
    let full = target(workspace, path).ok_or(io::ErrorKind::PermissionDenied)?;
    if expected.is_some_and(|p| p != full)
        || (expected.is_none() && !matches!(action, FileRequest::Stat))
    {
        return Err(io::Error::other("文件位置已变更"));
    }
    let root = win_file::physical_directory(workspace)?;
    let rel = relative::relative(&win_file::unprefixed(&root)?, &full)
        .ok_or(io::ErrorKind::PermissionDenied)?;
    let Some(name) = rel.file_name() else {
        return Ok(failure(
            "not-regular-file",
            format!("\"{path}\" is a directory"),
            path,
        ));
    };
    let open = || {
        let parent = relative::Parent::open(&root, rel.parent().unwrap(), false)?;
        parent.existing(name, !matches!(action, FileRequest::Stat))
    };
    let file = match open() {
        Ok(Some(file)) => file,
        Ok(None) => {
            return Ok(failure(
                "not-found",
                format!("no entry at \"{path}\""),
                path,
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(failure(
                "not-found",
                format!("no entry at \"{path}\""),
                path,
            ));
        }
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(failure(
            "not-regular-file",
            format!("\"{path}\" is not a regular file"),
            path,
        ));
    }
    let actual = win_file::unprefixed(&win_file::final_path(&file)?)?;
    if relative::relative(&full, &actual).is_none_or(|rest| !rest.as_os_str().is_empty()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let version = dshr_agent_core::desktop_file_version(&file)?;
    let mut stat = json!({"absolutePath":actual,"bytes":meta.len(),"version":version});
    match action {
        FileRequest::Stat => {}
        FileRequest::ReadPage { offset } => {
            let (text, lines, eof) = match page(file, offset, cancel) {
                Ok(page) => page,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    return Ok(failure("not-text", format!("\"{path}\" is not text"), path));
                }
                Err(e) if e.kind() == io::ErrorKind::FileTooLarge => {
                    return Ok(failure(
                        "too-large",
                        format!(
                            "lines {offset}-{} of \"{path}\" exceed the {PAGE_BYTES} byte cap",
                            offset.saturating_add(PAGE_LINES - 1)
                        ),
                        path,
                    ));
                }
                Err(e) => return Err(e),
            };
            stat["offset"] = json!(offset);
            stat["text"] = json!(text);
            stat["lines"] = json!(lines);
            stat["eof"] = json!(eof);
        }
        FileRequest::Read | FileRequest::ReadClipboardImage | FileRequest::ReadPreviewImage => {
            if meta.len() > FILE_BYTES {
                return Ok(failure(
                    "too-large",
                    format!("\"{path}\" exceeds the {FILE_BYTES} byte full-file cap"),
                    path,
                ));
            }
            let mut data = Vec::with_capacity(meta.len() as usize);
            file.take(FILE_BYTES + 1).read_to_end(&mut data)?;
            cancel.check()?;
            if data.len() as u64 != meta.len() {
                return Err(io::Error::other("文件大小已变更"));
            }
            stat["offset"] = json!(0);
            stat["eof"] = json!(true);
            return super::file_bytes(&action, json!({"ok":true,"value":stat}), data);
        }
        _ => return Err(io::ErrorKind::Unsupported.into()),
    }
    Ok(FileReply::Result(json!({"ok":true,"value":stat})))
}

fn page(
    mut file: impl Read,
    offset: u64,
    cancel: &Cancellation,
) -> io::Result<(String, u64, bool)> {
    let last = offset
        .checked_add(PAGE_LINES - 1)
        .filter(|_| offset > 0)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut line = 1;
    let mut result = Vec::new();
    let mut chunk = vec![0; 65536];
    let mut first = true;
    let mut eof = true;
    'read: loop {
        cancel.check()?;
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        let bytes = &chunk[..n];
        let bytes = if first {
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
        } else {
            bytes
        };
        first = false;
        for segment in bytes.split_inclusive(|b| *b == b'\n') {
            if line > last {
                eof = false;
                break 'read;
            }
            if segment.contains(&0) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if line >= offset {
                if result.len() + segment.len() > PAGE_BYTES + 1 {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                result.extend_from_slice(segment);
            }
            if segment.ends_with(b"\n") {
                line += 1;
            }
        }
    }
    let lines = if result.is_empty() {
        0
    } else {
        line - offset + u64::from(!result.ends_with(b"\n"))
    };
    if result.ends_with(b"\n") {
        result.pop();
    }
    if result.len() > PAGE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let text = String::from_utf8(result).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok((text, lines, eof))
}

pub(crate) async fn application(
    action: dshr_plugin_host::DesktopFileAction,
    home: &Path,
    workspace: &Path,
    path: &str,
    expected: Option<&Path>,
    cancel: &Cancellation,
) -> io::Result<serde_json::Value> {
    let FileReply::Result(stat) = read(FileRequest::Stat, workspace, path, expected, cancel)?
    else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let path = Path::new(
        stat["value"]["absolutePath"]
            .as_str()
            .ok_or(io::ErrorKind::NotFound)?,
    );
    let exe = crate::compatibility_host::desktop_installation()?;
    let profile = home.join("official-desktop");
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
        result = action.run(dshr_agent_core::plugin_runtime(), &exe, &profile, path) => result,
    }
}

// Only for an individual file selected by the transcript or skill client.
// Like dsh-api-workspace-files.locateFile, it may live outside the workspace.
// Never pass this parent directory to search, listing, tools or permissions.
fn selected_file(workspace: &Path, path: &str) -> io::Result<(PathBuf, String)> {
    let full = win_file::resolve_file_path(workspace, Path::new(path))?;
    let base = win_file::unprefixed(workspace)?;
    if relative::relative(&base, &full).is_some() {
        return Ok((base, path.to_owned()));
    }
    let parent = full.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let absolute = full.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    Ok((parent.to_owned(), absolute.to_owned()))
}

pub(crate) fn execute(
    action: FileRequest,
    home: &Path,
    workspace: &Path,
    path: &str,
    expected: Option<&Path>,
    cancel: &Cancellation,
) -> io::Result<FileReply> {
    use dshr_plugin_host::DesktopFileAction;
    cancel.check()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let access = match &action {
        FileRequest::CanOpen
        | FileRequest::Applications { .. }
        | FileRequest::Open { .. }
        | FileRequest::Reveal { .. } => Access::Application,
        _ => Access::File,
    };
    let _lease = runtime.block_on(authorize(home, access, cancel))?;
    cancel.check()?;
    let (base, selected) = selected_file(workspace, path)?;
    let workspace = base.as_path();
    let path = selected.as_str();
    let operation = match action {
        FileRequest::CanOpen => {
            return Ok(FileReply::Result(json!({"ok":true,"value":cfg!(windows)})));
        }
        FileRequest::Applications { .. } => DesktopFileAction::Applications,
        FileRequest::Reveal { .. } => DesktopFileAction::Reveal,
        FileRequest::Open { application, .. } => DesktopFileAction::Open(application),
        _ => return read(action, workspace, path, expected, cancel),
    };
    let claimed = expected.ok_or(io::ErrorKind::PermissionDenied)?;
    let value = runtime.block_on(application(
        operation,
        home,
        workspace,
        path,
        Some(claimed),
        cancel,
    ))?;
    Ok(FileReply::Result(json!({"ok":true,"value":value})))
}

#[test]
#[ignore = "requires pinned Windows Desktop"]
fn installed_native_file_registration_isolated_config() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("official-desktop/profiles/desktop");
    std::fs::create_dir_all(&profile)?;
    let patch = profile.join("cordis.patch.yml");
    let unchanged = || crate::stock_turn::registrations_unchanged(
        root.path(),
        &[("workspace", "@deepseek-ai/dsh-workspace"),
          ("workspace-changes", "@deepseek-ai/dsh-workspace-changes")],
    );
    std::fs::write(&patch, r#"[{"id":"llm-deepseek","config":{"baseURL":"http://127.0.0.1:9","apiKeyEnv":"KEY"}}]"#)?;
    assert!(unchanged());
    assert!(!crate::stock_turn::eligible(root.path(), None));
    for item in [
        "- id: workspace-changes\n  config: {}",
        "- id: workspace\n  disabled: true",
        "- id: unknown\n  config: {}",
        "- id: llm-deepseek\n  config: {}\n  intercept: {}",
        "- id: llm-deepseek\n  config: { key: !!js process.platform }",
    ] {
        std::fs::write(&patch, item)?;
        assert!(!unchanged(), "{item}");
    }
    Ok(())
}

#[test]
#[ignore = "requires pinned Windows Desktop"]
fn installed_native_file_registration_changes() -> io::Result<()> {
    let _profile = crate::compatibility_host::PROFILE_TEST_LOCK.lock().unwrap();
    use std::fs;
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?;
    let desktop = home.join("official-desktop");
    let profile = desktop.join("profiles/desktop");
    fs::create_dir_all(&profile)?;
    let patch = profile.join("cordis.patch.yml");
    fs::write(profile.join("cordis.yml"), "# empty root\n[]\n")?;
    fs::write(&patch, "- id: mcp-manager\n  disabled: true\n")?;
    let cancel = Cancellation::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let check = |access| runtime.block_on(authorize(&home, access, &cancel));
    let lease = check(Access::File)?.expect("custom profile must be inspected");
    check(Access::Changes)?;
    check(Access::Application)?;
    fs::write(home.join("file.txt"), "first\nsecond\n")?;
    let stat = || execute(FileRequest::Stat, &home, &home, "file.txt", None, &cancel);
    let FileReply::Result(metadata) = stat()? else {
        panic!()
    };
    let path = Path::new(metadata["value"]["absolutePath"].as_str().unwrap());
    let read = || {
        execute(
            FileRequest::Read,
            &home,
            &home,
            "file.txt",
            Some(path),
            &cancel,
        )
    };
    assert!(matches!(read()?, FileReply::Bytes(_)));
    fs::write(&patch, "- id: workspace-files\n  disabled: true\n")?;
    assert!(read().is_err());
    check(Access::Changes)?;
    fs::write(&patch, "- id: workspace-files\n  name: other-package\n")?;
    // Official composeEntries ignores patches whose name mismatches the
    // existing ID. Only the original package may satisfy a registration.
    assert!(stat().is_ok());
    assert!(
        runtime
            .block_on(lease.require(&[("workspace-files", "other-package")]))
            .is_err()
    );
    fs::write(
        &patch,
        "- id: workspace-files\n  intercept:\n    fs: other\n",
    )?;
    assert!(stat().is_err());
    fs::write(&patch, "- id: workspace-changes\n  disabled: true\n")?;
    assert!(check(Access::Changes).is_err());
    assert!(matches!(read()?, FileReply::Bytes(_)));
    fs::write(
        desktop.join("cordis.patch.yml"),
        "- id: open-in-app\n  disabled: true\n",
    )?;
    assert!(check(Access::Application).is_err());
    fs::write(
        profile.join("cordis.yml"),
        "- id: workspace-files\n  disabled: true\n",
    )?;
    assert!(stat().is_err());
    Ok(())
}

#[test]
fn text_page_bounds_and_empty_lines() -> io::Result<()> {
    let cancel = Cancellation::default();
    assert_eq!(
        page(&b"\xef\xbb\xbfa\r\n\nb\n"[..], 1, &cancel)?,
        ("a\r\n\nb".into(), 3, true)
    );
    assert_eq!(page(&b"\n"[..], 1, &cancel)?, ("".into(), 1, true));
    assert_eq!(page(&b"hello"[..], 2, &cancel)?, ("".into(), 0, true));
    assert_eq!(page(&b"a\nb"[..], 2, &cancel)?, ("b".into(), 1, true));
    assert!(!page("a\n".repeat(5001).as_bytes(), 1, &cancel)?.2);
    assert!(page(vec![b'x'; PAGE_BYTES + 1].as_slice(), 1, &cancel).is_err());
    assert!(page(&b"\x00"[..], 1, &cancel).is_err());
    Ok(())
}
