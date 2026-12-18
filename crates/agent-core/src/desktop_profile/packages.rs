//! Execute the pinned manager on a sibling working copy. A failed pnpm
//! update can leave a new node_modules even after restoring package.json.
use super::*;
use crate::Cancellation;
use dshr_plugin_host::DesktopPackageChange;
use sha2::{Digest, Sha256};
use std::os::windows::fs::MetadataExt;
use tempfile::TempDir;

const MANIFEST: &str = "package.json";
const MODULES: &str = "node_modules";
const LOCK: &str = "pnpm-lock.yaml";
const WORKSPACE: &str = "pnpm-workspace.yaml";
const FILES: &[&str] = &[
    MANIFEST,
    LOCK,
    WORKSPACE,
    ".npmrc",
    "compatibility.json",
    PATCH,
    MODULES,
];

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

// Copy only ordinary package trees. A junction can point outside the
// managed profile, and a link into the live tree would defeat rollback.
fn visit(source: &Path, copy: Option<&Path>, hash: &mut Sha256) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_attributes()
        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
    {
        return Err(denied());
    }
    let name = source.file_name().ok_or_else(denied)?.as_encoded_bytes();
    hash.update(name.len().to_le_bytes());
    hash.update(name);
    if meta.is_dir() {
        if let Some(to) = copy {
            fs::create_dir(to)?;
        }
        let mut paths = fs::read_dir(source)?.collect::<Result<Vec<_>, _>>()?;
        paths.sort_by_key(|item| item.file_name());
        hash.update([1]);
        hash.update(paths.len().to_le_bytes());
        for item in paths {
            visit(
                &item.path(),
                copy.map(|dir| dir.join(item.file_name())).as_deref(),
                hash,
            )?;
        }
    } else if meta.is_file() {
        hash.update([0]);
        hash.update(meta.len().to_le_bytes());
        let mut file = fs::File::open(source)?;
        io::copy(&mut file, hash)?;
        if let Some(to) = copy {
            fs::copy(source, to)?;
        }
    } else {
        return Err(denied());
    }
    Ok(())
}

fn fingerprint(dir: &Path, copy: Option<&Path>) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    for name in FILES {
        let path = dir.join(name);
        if path.try_exists()? {
            visit(&path, copy.map(|to| to.join(name)).as_deref(), &mut hash)?;
        }
    }
    Ok(hash.finalize().into())
}

// pnpm 11 writes absolute paths on Windows, but reads relative ones
// against node_modules. Only relocate the default store for hoisted installs.
fn relocate_store(stage: &Path, previous: &Path) -> io::Result<()> {
    let path = stage.join(MODULES).join(".modules.yaml");
    let Some(source) = read(&path)? else {
        return Ok(());
    };
    let mut state: Value = serde_json::from_str(&source)?;
    let store = Path::new(state["virtualStoreDir"].as_str().ok_or_else(denied)?);
    if store == Path::new(".pnpm") {
        return Ok(());
    }
    if store != previous.join(MODULES).join(".pnpm") || state["nodeLinker"] != "hoisted" {
        return Err(io::Error::other("unsupported package store layout"));
    }
    state["virtualStoreDir"] = json!(".pnpm");
    let mut replacement = tempfile::NamedTempFile::new_in(stage)?;
    serde_json::to_writer_pretty(&mut replacement, &state)?;
    replacement.persist(path).map_err(|error| error.error)?;
    Ok(())
}

struct WorkingCopy {
    dir: PathBuf,
    stage: TempDir,
    before: [u8; 32],
    parent: Parent,
    _writer: fs::File,
}

impl WorkingCopy {
    fn open(inputs: &Inputs) -> io::Result<Self> {
        let root = inputs.home.canonicalize()?;
        let parent = Parent::open(&root, Path::new(DIR), true)?;
        let writer = parent.lease()?;
        inputs.check()?;
        let dir = inputs.home.join(DIR);
        let stage = tempfile::Builder::new()
            .prefix(".dshr-package-")
            .tempdir_in(dir.parent().ok_or_else(denied)?)?;
        let before = fingerprint(&dir, Some(stage.path()))?;
        relocate_store(stage.path(), &dir)?;
        Ok(Self {
            dir,
            stage,
            before,
            parent,
            _writer: writer,
        })
    }

    fn keep_log(&self, source: &str) -> io::Result<PathBuf> {
        let root = self.stage.path();
        let path = Path::new(source);
        let relative = path
            .strip_prefix(root.join(".plugin-manager/logs"))
            .map_err(|_| denied())?;
        let operation = relative.parent().ok_or_else(denied)?;
        if operation.components().count() != 1
            || relative.file_name() != Some(OsStr::new("pnpm.log"))
        {
            return Err(denied());
        }
        let folder = Path::new(".plugin-manager/logs").join(operation);
        let input = Parent::open(&root.canonicalize()?, &folder, false)?;
        let name = OsStr::new("pnpm.log");
        let mut file = input.existing(name, true)?.ok_or_else(denied)?;
        let output = Parent::open(&self.dir.canonicalize()?, &folder, true)?;
        let mut log = output.stage()?;
        io::copy(&mut file, &mut log.file)?;
        log.publish_synced(name)?;
        Ok(self.dir.join(folder).join(name))
    }

    fn publish(&self, inputs: &Inputs, document: Value, selection_only: bool) -> io::Result<()> {
        let mut manifest = self.parent.stage()?;
        serde_json::to_writer_pretty(&mut manifest.file, &document)?;
        manifest.file.write_all(b"\n")?;
        manifest.file.sync_all()?;
        let source = self.stage.path();
        // Check the output before moving anything into the live profile.
        fingerprint(source, None)?;
        relocate_store(source, source)?;
        if self.before != fingerprint(&self.dir, None)? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        inputs.check()?;
        let backup = tempfile::Builder::new()
            .prefix(".dshr-previous-")
            .tempdir_in(self.dir.parent().ok_or_else(denied)?)?;
        let mut changes = Vec::new();
        let commit = (|| {
            if !selection_only {
                for name in [MODULES, LOCK, WORKSPACE] {
                    let live = self.dir.join(name);
                    let new = source.join(name);
                    if name == WORKSPACE && live.try_exists()? {
                        if fs::read(&live)? != fs::read(&new)? {
                            return Err(denied());
                        }
                        continue;
                    }
                    let old = backup.path().join(name);
                    let existed = live.try_exists()?;
                    if existed {
                        fs::rename(&live, &old)?;
                    }
                    changes.push((name, existed, false));
                    if new.try_exists()? {
                        fs::rename(&new, &live)?;
                        changes.last_mut().unwrap().2 = true;
                    }
                }
            }
            inputs.check()?;
            manifest.publish(OsStr::new(MANIFEST), inputs.manifest.is_some())
        })();
        if let Err(error) = commit {
            let mut failed = false;
            for (name, existed, published) in changes.into_iter().rev() {
                let live = self.dir.join(name);
                if published && fs::rename(&live, source.join(name)).is_err() {
                    failed = true;
                }
                if existed && fs::rename(backup.path().join(name), &live).is_err() {
                    failed = true;
                }
            }
            if failed {
                return Err(io::Error::other(format!(
                    "profile rollback failed: {error}, backup: {}",
                    backup.keep().display()
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

impl DesktopProfileSnapshot {
    fn owned_package(&self, name: &str) -> io::Result<&Value> {
        let mut rows = self.inventory["bundles"]
            .as_array()
            .ok_or_else(denied)?
            .iter()
            .filter(|row| row["name"] == name);
        let row = rows.next().ok_or_else(denied)?;
        if rows.next().is_some()
            || row["availability"] != "profile"
            || row["installed"] != true
            || row["removable"] != true
            || row.get("readOnlyReason").is_some()
        {
            return Err(denied());
        }
        Ok(row)
    }

    pub async fn install_package(
        &self,
        spec: &str,
        registry: Option<&str>,
        exact: bool,
        request: &str,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        cancel.check()?;
        let inspected = self
            .inspect_with_cancel(spec, registry, cancel.cancelled())
            .await?;
        let info = &inspected["value"];
        if inspected["ok"] != true
            || info["status"] != "accepted"
            || info["kind"] != "registry"
            || info["bundle"] != true
        {
            return Err(denied());
        }
        let name = info["name"].as_str().ok_or_else(denied)?;
        let version = info["version"].as_str().ok_or_else(denied)?;
        let options = json!({"enabled":false, "saveExact":exact, "registry":info["registry"],
            "expected":{"name":name,"version":version},"requestId":request});
        self.apply_package(
            name,
            Some(version),
            DesktopPackageChange::Install { spec, options },
            cancel,
        )
        .await
    }

    pub async fn update_package(
        &self,
        name: &str,
        version: &str,
        registry: Option<&str>,
        request: &str,
    ) -> io::Result<Value> {
        let row = self.owned_package(name)?;
        if row["update"] != "registry" {
            return Err(denied());
        }
        let versions = self.package_versions(name).await?;
        let listing = &versions["value"];
        if listing["status"] != "listed"
            || !listing["versions"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|item| item["version"] == version))
            || registry.is_some_and(|url| listing["registry"] != url)
        {
            return Err(denied());
        }
        let options = json!({"requestId":request,"registry":listing["registry"]});
        self.apply_package(
            name,
            Some(version),
            DesktopPackageChange::Update {
                name,
                version,
                options,
            },
            &Cancellation::default(),
        )
        .await
    }

    pub async fn remove_package(&self, name: &str) -> io::Result<Value> {
        self.owned_package(name)?;
        self.apply_package(
            name,
            None,
            DesktopPackageChange::Remove { name },
            &Cancellation::default(),
        )
        .await
    }

    pub(super) async fn select_package(&self, name: &str, enabled: bool) -> io::Result<Value> {
        self.owned_package(name)?;
        self.apply_package(
            name,
            None,
            DesktopPackageChange::Enable { name, enabled },
            &Cancellation::default(),
        )
        .await
    }

    async fn apply_package(
        &self,
        name: &str,
        version: Option<&str>,
        change: DesktopPackageChange<'_>,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        if name.contains(['\\', ':']) || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(denied());
        }
        let mut expected: Value = match &self.inputs.manifest {
            Some(text) => serde_json::from_str(text)?,
            None => {
                json!({"name":"dsh-profile-desktop", "private":true,"dependencies":{},"dsh":{"profile":{"bundles":self.inventory["selection"]}}})
            }
        };
        let update = matches!(change, DesktopPackageChange::Update { .. });
        let selection = match change {
            DesktopPackageChange::Enable { enabled, .. } => Some(enabled),
            DesktopPackageChange::Remove { .. } => Some(false),
            _ => None,
        };
        let toggle = matches!(change, DesktopPackageChange::Enable { .. });
        if let Some(enabled) = selection {
            let rows = expected
                .pointer_mut("/dsh/profile/bundles")
                .and_then(Value::as_array_mut)
                .ok_or_else(denied)?;
            if enabled && !rows.iter().any(|v| v == name) {
                rows.push(json!(name));
            }
            if !enabled {
                rows.retain(|v| v != name);
            }
        }
        let transaction = WorkingCopy::open(&self.inputs)?;
        cancel.check()?;
        let stage = transaction.stage.path();
        let mut reply = self
            .registrations
            .prepare_package(stage, change, cancel.cancelled())
            .await?;
        if reply["ok"] != true {
            return Ok(reply);
        }
        let outcome = if update {
            &mut reply["value"]["result"]
        } else {
            &mut reply["value"]
        };
        if let Some(result) = outcome
            .get_mut("packageResult")
            .and_then(Value::as_object_mut)
            && let Some(Value::String(path)) = result.remove("logPath")
            && let Ok(saved) = transaction.keep_log(&path)
        {
            result.insert("logPath".into(), json!(saved));
        }
        if matches!(
            outcome["application"].as_str(),
            Some("failed" | "cancelled")
        ) {
            outcome["changed"] = json!(false);
            return Ok(reply);
        }
        if outcome["application"] != "restart-required" || outcome["target"] != name {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected package receipt",
            ));
        }
        let mut document: Value = serde_json::from_slice(&fs::read(stage.join(MANIFEST))?)?;
        if self.inputs.manifest.is_none() {
            document["name"] = expected["name"].clone();
        }
        if let Some(version) = version {
            let installed: Value =
                serde_json::from_slice(&fs::read(stage.join(MODULES).join(name).join(MANIFEST))?)?;
            if installed["name"] != name
                || installed["version"] != version
                || outcome["version"] != version
                || !document["dependencies"][name].is_string()
            {
                return Err(denied());
            }
            expected["dependencies"][name] = document["dependencies"][name].clone();
        } else if !toggle {
            expected["dependencies"]
                .as_object_mut()
                .ok_or_else(denied)?
                .remove(name);
            // pnpm may omit the dependencies key after removing its last
            // entry. Preserve the original manifest shape in that case.
            if document.get("dependencies").is_none() && expected["dependencies"] == json!({}) {
                document["dependencies"] = json!({});
            }
            if stage.join(MODULES).join(name).try_exists()? {
                return Err(io::Error::other(
                    "removed package still present in the working copy",
                ));
            }
        }
        if expected != document {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected profile manifest changes",
            ));
        }
        cancel.check()?;
        transaction.publish(&self.inputs, expected, toggle)?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_stage_never_overwrites_the_live_package_tree() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join(DIR);
        fs::create_dir_all(dir.join(MODULES))?;
        fs::write(dir.join(MANIFEST), "{}")?;
        let inputs = Inputs::capture(root.path())?;
        let work = WorkingCopy::open(&inputs)?;
        assert!(WorkingCopy::open(&inputs).is_err());
        fs::write(dir.join(MODULES).join("external"), "keep")?;
        assert_eq!(
            work.publish(&inputs, json!({"changed":true}), false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read_to_string(dir.join(MANIFEST))?, "{}");
        assert_eq!(
            fs::read_to_string(dir.join(MODULES).join("external"))?,
            "keep"
        );
        Ok(())
    }

    #[test]
    fn late_failure_restores_previous_modules_and_lock() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join(DIR);
        fs::create_dir_all(dir.join(MODULES))?;
        fs::write(dir.join(MANIFEST), "{}")?;
        fs::write(dir.join(MODULES).join("version"), "one")?;
        fs::write(dir.join(LOCK), "before")?;
        fs::write(dir.join(WORKSPACE), "custom")?;
        let inputs = Inputs::capture(root.path())?;
        let work = WorkingCopy::open(&inputs)?;
        let stage = work.stage.path();
        fs::write(stage.join(MODULES).join("version"), "two")?;
        fs::write(stage.join(LOCK), "after")?;
        fs::write(stage.join(WORKSPACE), "unexpected")?;
        assert!(
            work.publish(&inputs, json!({"changed":true}), false)
                .is_err()
        );
        assert_eq!(fs::read_to_string(dir.join(MANIFEST))?, "{}");
        assert_eq!(fs::read_to_string(dir.join(LOCK))?, "before");
        assert_eq!(
            fs::read_to_string(dir.join(MODULES).join("version"))?,
            "one"
        );
        assert_eq!(fs::read_to_string(dir.join(WORKSPACE))?, "custom");
        Ok(())
    }
}
