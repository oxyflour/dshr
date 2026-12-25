mod diff;
mod windows;

pub use diff::{FileDiffLine, chat_file_diff};

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use dshr_agent_core::{Cancellation, ToolReply};
use dshr_plugin_host::profile::ProfilePlan;
use serde::Serialize;
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

use super::observation::{FileObservations, FileVersion, Observation};
use super::read::{self, FsFailure};
use super::{invalid, paths};

const DIFF_BASIS_BYTES: u64 = 10 * 1024 * 1024;
const PAGE_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Default)]
pub(crate) struct Selection {
    pub(crate) write: bool,
    pub(crate) edit: bool,
}

impl Selection {
    pub(crate) fn enabled(self) -> bool {
        self.write || self.edit
    }

    pub(super) fn contains(self, name: &str) -> bool {
        (name == "write" && self.write) || (name == "edit" && self.edit)
    }

    pub(super) fn configure(
        self,
        profile: Option<&ProfilePlan>,
        original: Option<&mut Value>,
    ) -> io::Result<()> {
        let config = profile
            .map(|plan| plan.enabled_config("tool-fs", "@deepseek-ai/dsh-tool-fs"))
            .transpose()?
            .unwrap_or(&Value::Null);
        if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
            return Err(invalid("tool-fs expects a literal config object"));
        }
        for (name, requested) in [("write", self.write), ("edit", self.edit)] {
            if requested {
                match config.get(name) {
                    None | Some(Value::Bool(true)) => (),
                    Some(Value::Bool(false)) => {
                        return Err(invalid(format!("tool-fs config.{name} is disabled")));
                    }
                    _ => return Err(invalid(format!("tool-fs config.{name} must be boolean"))),
                }
            }
        }
        if let Some(original) = original {
            if original.is_null() {
                *original = json!({"read": false, "readImage": false, "applyPatch": false});
            }
            original["write"] = json!(self.write);
            original["edit"] = json!(self.edit);
        }
        Ok(())
    }
}

pub(super) fn execute(
    directory: &paths::SearchDirectory,
    data_root: &Path,
    name: &str,
    raw: &str,
    cancellation: &Cancellation,
    observations: Option<&FileObservations>,
) -> io::Result<ToolReply> {
    let args = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw).unwrap_or(Value::Null)
    };
    let path = match validate(name, &args) {
        Ok(path) => path,
        Err(violation) => {
            return Ok(ToolReply::failure(
                format!("Error: invalid arguments: {violation}"),
                "ToolArgsError",
                "INVALID_ARGS",
            ));
        }
    };
    let target = match Target::authorize(directory, &absolute_data_root(data_root)?, path) {
        Ok(target) => target,
        Err(failure) => return Ok(failure.reply()),
    };
    Ok(apply(directory, &target, name, &args, cancellation, observations, None, |receipt| {
        let path = &receipt.path;
        let hunks = match &receipt.before {
            Some(before) => diff::hunks(path, before, &receipt.after, cancellation)?,
            None => Vec::new(),
        };
        let (text, meta) = if let Some(operation) = receipt.operation {
            let verb = if operation == "create" { "Created" } else { "Updated" };
            (
                format!("<path>{path}</path>\n<type>file</type>\n<content>\n{verb} file\n</content>"),
                json!({"operation": operation, "path": path, "diffs": hunks}),
            )
        } else {
            let text = if args["replace_all"] == true {
                format!("The file {path} has been updated. All occurrences were successfully replaced.")
            } else {
                format!("The file {path} has been updated successfully.")
            };
            (text, json!({"path": path, "diffs": hunks}))
        };
        Ok(ToolReply::text(text, Some(meta)))
    })?
    .unwrap_or_else(|mut failure| {
        if failure.code == "FS_STALE_VERSION" {
            failure.message.push_str(" — re-read the file, then retry");
        } else if failure.code == "FS_NOT_OBSERVED" {
            failure.message = format!("cannot modify \"{}\": file has not been read — read the file, then retry", target.display);
        }
        failure.reply()
    }))
}

fn validate<'a>(name: &str, args: &'a Value) -> Result<&'a str, String> {
    let fields = args.as_object().ok_or(r#""arguments" must be an object"#)?;
    let required: &[&str] = if name == "write" {
        &["file_path", "content"]
    } else {
        &["file_path", "old_string", "new_string"]
    };
    let mut violations = Vec::new();
    for key in required {
        if !fields.contains_key(*key) {
            violations.push(format!(r#"missing required property "{key}""#));
        }
    }
    for key in required {
        if fields.get(*key).is_some_and(|value| !value.is_string()) {
            violations.push(format!(r#""{key}" must be a string"#));
        }
    }
    if name == "edit"
        && fields
            .get("replace_all")
            .is_some_and(|value| !value.is_boolean())
    {
        violations.push(r#""replace_all" must be a boolean"#.into());
    }
    if !violations.is_empty() {
        return Err(violations.join("; "));
    }
    let path = args["file_path"].as_str().expect("validated path");
    if path
        .trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}')
        .is_empty()
    {
        return Err("file_path must be a non-empty string".into());
    }
    if name == "edit" {
        if args["old_string"] == "" {
            return Err("old_string must be a non-empty string".into());
        }
        if args["old_string"] == args["new_string"] {
            return Err("old_string and new_string must differ".into());
        }
    }
    Ok(path)
}

fn absolute_data_root(data_root: &Path) -> io::Result<PathBuf> {
    match data_root.canonicalize() {
        Ok(path) => paths::unprefixed(&path),
        Err(error) if paths::missing(&error) => std::path::absolute(data_root),
        Err(error) => Err(error),
    }
}

struct Target {
    display: String,
    root: PathBuf,
    relative: PathBuf,
}

impl Target {
    fn authorize(
        directory: &paths::SearchDirectory,
        data_root: &Path,
        request: &str,
    ) -> Result<Self, FsFailure> {
        let path = directory
            .file_path(&read::expand_home(request))
            .map_err(|error| read::io_failure("resolve", request, error))?;
        let (root, relative) = directory
            .mutation_root(&path)
            .map_err(|error| read::io_failure("resolve", request, error))?
            .ok_or_else(|| denied(request, "path is outside the session workspace"))?;
        if relative.as_os_str().is_empty() {
            return Err(FsFailure::new(
                "FS_NOT_REGULAR_FILE",
                format!("cannot modify \"{request}\": not a regular file"),
            ));
        }
        if windows::relative(data_root, &path).is_some() {
            return Err(denied(
                request,
                "path is inside the active session data directory",
            ));
        }
        for component in relative.components() {
            if !matches!(component, Component::Normal(name) if name.to_str().is_some_and(valid_name))
            {
                return Err(denied(request, "unsupported Windows file component"));
            }
        }
        let display = path
            .into_os_string()
            .into_string()
            .map_err(|_| denied(request, "path must be Unicode"))?;
        Ok(Self {
            display,
            root,
            relative,
        })
    }
}

fn valid_name(name: &str) -> bool {
    let name_upper = name.to_ascii_uppercase();
    let stem = name_upper.split('.').next().unwrap_or_default().trim_end();
    !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|ch| ch < ' ' || "<>:\"/\\|?*".contains(ch))
        && !name_upper.starts_with(".DSHR-MUTATION-")
        && !matches!(stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        && !["COM", "LPT"].into_iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(suffix.as_bytes(), [b'0'..=b'9']) || matches!(suffix, "¹" | "²" | "³")
            })
        })
}

pub(super) struct Access<'a> {
    directory: &'a paths::SearchDirectory,
    data_root: PathBuf,
    cancellation: &'a Cancellation,
    observations: Option<&'a FileObservations>,
    name: &'a str,
    arguments: Value,
    target: Option<Target>,
    resolved: bool,
    published: bool,
    denial: Option<FsFailure>,
    receipt: Option<(String, usize)>,
}

impl<'a> Access<'a> {
    pub(super) fn new(
        directory: &'a paths::SearchDirectory,
        data_root: &Path,
        name: &'a str,
        arguments: &str,
        cancellation: &'a Cancellation,
        observations: Option<&'a FileObservations>,
    ) -> io::Result<Self> {
        let data_root = absolute_data_root(data_root)?;
        Ok(Self {
            directory,
            data_root,
            cancellation,
            observations,
            name,
            arguments: serde_json::from_str(arguments).unwrap_or(Value::Null),
            target: None,
            resolved: false,
            published: false,
            denial: None,
            receipt: None,
        })
    }

    pub(super) fn published(&self) -> bool {
        self.published
    }

    pub(super) fn take_denial(&mut self) -> Option<FsFailure> {
        self.denial.take()
    }

    pub(super) fn respond(
        &mut self,
        operation: &str,
        args: Value,
        capture: Option<&dyn Fn(&Path)>,
    ) -> io::Result<Value> {
        self.cancellation.check()?;
        match operation {
            "fs/open" if !self.resolved => {
                self.resolved = true;
                let request = args["path"]
                    .as_str()
                    .filter(|path| self.arguments["file_path"] == *path)
                    .ok_or_else(|| invalid("original mutation requested a different path"))?;
                match Target::authorize(self.directory, &self.data_root, request) {
                    Ok(target) => {
                        let reply = json!({"path": target.display, "displayPath": target.display});
                        self.target = Some(target);
                        Ok(reply)
                    }
                    Err(error) => Ok(error.wire()),
                }
            }
            "fs/change" => {
                let target = self
                    .target
                    .take()
                    .ok_or_else(|| invalid("original mutation has no authorized target"))?;
                let result = apply(
                    self.directory,
                    &target,
                    self.name,
                    &self.arguments,
                    self.cancellation,
                    self.observations,
                    capture,
                    Ok,
                );
                match result {
                    Ok(Ok(mutation)) => {
                        self.published = true;
                        self.receipt = Some((serde_json::to_string(&mutation)?, 0));
                        Ok(Value::Null)
                    }
                    Ok(Err(failure)) if failure.code == "FS_SANDBOX_DENIED" => {
                        // The original tool maps this code assuming a JS escalation policy.
                        // Keep Rust's boundary denial authoritative for this composition.
                        let response = failure.wire();
                        self.denial = Some(failure);
                        Ok(response)
                    }
                    Ok(Err(failure)) => Ok(failure.wire()),
                    Err(error) => Err(error),
                }
            }
            "fs/change-page" => {
                let (receipt, cursor) = self
                    .receipt
                    .as_mut()
                    .ok_or_else(|| invalid("no unread original mutation receipt"))?;
                let to = receipt
                    .floor_char_boundary(cursor.saturating_add(PAGE_BYTES).min(receipt.len()));
                let done = to == receipt.len();
                let response = json!({"chunk": &receipt[*cursor..to], "done": done});
                *cursor = to;
                if done {
                    self.receipt = None;
                }
                Ok(response)
            }
            _ => Err(invalid("unexpected original mutation callback")),
        }
    }
}

#[derive(Serialize)]
struct Mutation {
    path: String,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<&'static str>,
    before: Option<String>,
    after: String,
}

#[derive(Clone, Copy)]
enum Guard {
    Unconditional,
    CreateOnly,
    Match(FileVersion),
}

impl Guard {
    fn select(
        observations: Option<&FileObservations>,
        directory: &paths::SearchDirectory,
        target: &Target,
        write: bool,
    ) -> Result<Self, FsFailure> {
        let Some(observations) = observations else {
            return Ok(Self::Unconditional);
        };
        let (display, canonical) = directory
            .file_target(Path::new(&target.display))
            .map_err(|error| read::io_failure("resolve", &target.display, error))?;
        let key = canonical
            .as_deref()
            .map(paths::unprefixed)
            .transpose()
            .map_err(|error| read::io_failure("resolve", &target.display, error))?
            .unwrap_or(display);
        let key = key
            .to_str()
            .ok_or_else(|| denied(&target.display, "path must be Unicode"))?;
        match observations.get(key) {
            Some(Observation::Present(version)) => Ok(Self::Match(version)),
            _ if write => Ok(Self::CreateOnly),
            Some(Observation::Absent) => Err(FsFailure::new(
                "FS_NOT_FOUND",
                format!("cannot edit \"{}\": not found", target.display),
            )),
            None => Err(FsFailure::new(
                "FS_NOT_OBSERVED",
                format!("edit requires reading \"{}\" first", target.display),
            )),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply<T>(
    directory: &paths::SearchDirectory,
    target: &Target,
    name: &str,
    args: &Value,
    cancellation: &Cancellation,
    observations: Option<&FileObservations>,
    capture: Option<&dyn Fn(&Path)>,
    finish: impl FnOnce(Mutation) -> io::Result<T>,
) -> io::Result<Result<T, FsFailure>> {
    let write = name == "write";
    let display = &target.display;
    let guard = match Guard::select(observations, directory, target, write) {
        Ok(guard) => guard,
        Err(failure) => return Ok(Err(failure)),
    };
    let parts = &target.relative;
    let filename = parts.file_name().expect("authorized filename");
    let parent_path = parts.parent().expect("authorized file parent");
    let convert = |error: io::Error| {
        if error.raw_os_error().is_some_and(|code| {
            code == ERROR_SHARING_VIOLATION as i32 || code == ERROR_LOCK_VIOLATION as i32
        }) {
            stale(name, display)
        } else {
            read::io_failure(name, display, error)
        }
    };
    let denied_non_file = || {
        FsFailure::new(
            "FS_NOT_REGULAR_FILE",
            format!("cannot {name} \"{display}\": not a regular file"),
        )
    };
    let create_parent = write && !matches!(guard, Guard::Match(_));
    let parent = match windows::Parent::open(&target.root, parent_path, create_parent) {
        Ok(parent) => parent,
        Err(error) if !create_parent && paths::missing(&error) => {
            return Ok(Err(stale_missing(name, display)));
        }
        Err(error) => return Ok(Err(convert(error))),
    };
    let _lease = match parent.lease() {
        Ok(lease) => lease,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Ok(Err(stale(name, display)));
        }
        Err(error) => return Ok(Err(convert(error))),
    };
    let mut can_read = true;
    let existing = match parent.existing(filename, true) {
        Ok(existing) => existing,
        Err(error)
            if write
                && error.kind() == io::ErrorKind::PermissionDenied
                && error.raw_os_error().is_some() =>
        {
            can_read = false;
            match parent.existing(filename, false) {
                Ok(existing) => existing,
                Err(error) => return Ok(Err(convert(error))),
            }
        }
        Err(error) => return Ok(Err(convert(error))),
    };
    let info = if let Some(file) = &existing {
        let metadata = match file.metadata() {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return Ok(Err(denied_non_file())),
            Err(error) => return Ok(Err(convert(error))),
        };
        let version = match windows::identity(file) {
            Ok(version) => version,
            Err(error) => return Ok(Err(convert(error))),
        };
        let canonical = match read::final_path(file).and_then(|path| paths::unprefixed(&path)) {
            Ok(path) => path,
            Err(error) => return Ok(Err(convert(error))),
        };
        Some((metadata.len(), version, canonical))
    } else {
        None
    };
    match (guard, &existing) {
        (Guard::CreateOnly, Some(_)) => {
            return Ok(Err(FsFailure::new(
                "FS_NOT_OBSERVED",
                format!("cannot overwrite existing \"{display}\" without reading it first"),
            )));
        }
        (Guard::Match(expected), Some(file)) => match FileVersion::read(file) {
            Ok(actual) if actual == expected => (),
            Ok(_) => return Ok(Err(stale(name, display))),
            Err(error) => return Ok(Err(convert(error))),
        },
        (Guard::Match(_), None) => return Ok(Err(stale_missing(name, display))),
        _ => (),
    }
    let payload = if write {
        let content = args["content"]
            .as_str()
            .ok_or_else(|| invalid("original write body is not the model's text"))?;
        let before = match (&info, &existing) {
            (Some((len, _, _)), Some(file))
                if can_read
                    && *len < DIFF_BASIS_BYTES
                    && (content.len() as u64) < DIFF_BASIS_BYTES =>
            {
                match read_content(file.take(len + 1), cancellation) {
                    Ok(bytes) if bytes.len() as u64 == *len => {
                        input_text(&bytes).ok().map(normalized)
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                    _ => None,
                }
            }
            _ => None,
        };
        Payload {
            before,
            after: normalized(content),
            bytes: content.to_owned(),
        }
    } else {
        let Some(file) = &existing else {
            return Ok(Err(stale(name, display)));
        };
        let bytes = match read_content(file, cancellation) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(error) => return Ok(Err(convert(error))),
        };
        let original = match input_text(&bytes) {
            Ok(text) => text,
            Err(detail) => {
                return Ok(Err(FsFailure::new(
                    "FS_NOT_TEXT",
                    format!("cannot edit \"{display}\": {detail}"),
                )));
            }
        };
        match edit(display, original, args) {
            Ok(payload) => payload,
            Err(failure) => return Ok(Err(failure)),
        }
    };
    let destination = match &info {
        Some((_, _, path)) => path.clone(),
        None => match parent.location().and_then(|path| paths::unprefixed(&path)) {
            Ok(path) => path.join(filename),
            Err(error) => return Ok(Err(convert(error))),
        },
    };
    let name_in_directory = destination
        .file_name()
        .ok_or_else(|| invalid("mutation target lost its filename"))?;
    let Some(canonical) = destination.to_str() else {
        return Ok(Err(denied(display, "path must be Unicode")));
    };
    if target.root.as_path() == directory.workspace_root()
        && let Some(capture) = capture
    {
        cancellation.check()?;
        capture(&destination);
    }

    let staged = if observations.is_some() {
        parent.stage_with_version()
    } else {
        parent.stage()
    };
    let mut stage = match staged {
        Ok(stage) => stage,
        Err(error) => return Ok(Err(convert(error))),
    };
    for chunk in payload.bytes.as_bytes().chunks(PAGE_BYTES) {
        cancellation.check()?;
        if let Err(error) = stage.file.write_all(chunk) {
            return Ok(Err(convert(error)));
        }
    }
    let version = match stage
        .file
        .sync_all()
        .and_then(|()| windows::identity(&stage.file))
    {
        Ok((volume, id)) => format!("{volume:016x}-{:032x}", u128::from_le_bytes(id)),
        Err(error) => return Ok(Err(convert(error))),
    };
    let receipt = finish(Mutation {
        path: canonical.to_owned(),
        version,
        before: payload.before,
        after: payload.after,
        operation: write.then_some(if info.is_some() { "update" } else { "create" }),
    })?;
    match parent.version(name_in_directory) {
        Ok(current) if current == info.as_ref().map(|(_, version, _)| *version) => (),
        Ok(_) => return Ok(Err(stale(name, display))),
        Err(error) => return Ok(Err(convert(error))),
    }
    cancellation.check()?;
    if let Err(error) = stage.rename(name_in_directory, info.is_some()) {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Ok(Err(stale(name, display)));
        }
        return Ok(Err(convert(error)));
    }
    if let Some(observations) = observations
        && let Ok(version) = FileVersion::read(&stage.file)
    {
        observations.record(canonical, Observation::Present(version));
    }
    Ok(Ok(receipt))
}

struct Payload {
    before: Option<String>,
    after: String,
    bytes: String,
}

fn edit(display: &str, original: &str, args: &Value) -> Result<Payload, FsFailure> {
    let before = normalized(original);
    let old = normalized(args["old_string"].as_str().unwrap_or_default());
    let new = normalized(args["new_string"].as_str().unwrap_or_default());
    let count = if old.is_empty() {
        0
    } else {
        before.matches(&old).count()
    };
    if count == 0 {
        return Err(FsFailure::new(
            "FS_EDIT_NOT_FOUND",
            format!("old_string was not found in \"{display}\""),
        ));
    }
    if count > 1 && args["replace_all"] != true {
        return Err(FsFailure::new(
            "FS_AMBIGUOUS_EDIT",
            format!(
                "old_string matched {count} times in \"{display}\"; provide a more specific old_string or set replace_all to true"
            ),
        ));
    }
    let after = before.replace(&old, &new);
    let sample: Vec<_> = original.encode_utf16().take(4096).collect();
    let newlines = sample.iter().filter(|&&unit| unit == 10).count();
    let crlf = sample.windows(2).filter(|pair| *pair == [13, 10]).count();
    let bytes = if crlf > newlines - crlf {
        normalized(&after).replace('\n', "\r\n")
    } else {
        after.clone()
    };
    Ok(Payload {
        before: Some(before),
        after,
        bytes,
    })
}

fn input_text(bytes: &[u8]) -> Result<&str, &'static str> {
    if memchr::memchr(0, bytes).is_some() {
        return Err("binary file");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "invalid UTF-8 text")?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

fn normalized(content: &str) -> String {
    content.replace("\r\n", "\n")
}

fn read_content(mut source: impl Read, cancellation: &Cancellation) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    loop {
        cancellation.check()?;
        let count = (&mut source)
            .take(PAGE_BYTES as u64)
            .read_to_end(&mut content)?;
        if count < PAGE_BYTES {
            return Ok(content);
        }
    }
}

fn stale(operation: &str, display: &str) -> FsFailure {
    FsFailure::new(
        "FS_STALE_VERSION",
        format!("cannot {operation} \"{display}\": file changed since it was read"),
    )
}

fn stale_missing(operation: &str, display: &str) -> FsFailure {
    if operation == "write" {
        FsFailure::new(
            "FS_STALE_VERSION",
            format!("cannot write \"{display}\": file no longer exists"),
        )
    } else {
        stale(operation, display)
    }
}

fn denied(path: &str, reason: &str) -> FsFailure {
    FsFailure::new(
        "FS_SANDBOX_DENIED",
        format!("cannot resolve \"{path}\": {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dshr_agent_core::{PersistenceBackend, SandboxMode, Session, SessionLocation};
    use dshr_session_log::{Encoding, SessionPersistence};

    #[test]
    fn full_access_allows_sibling_directory_while_protecting_data_root() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let sibling = root.path().join("sibling");
        let data_root = root.path().join("sessions");
        std::fs::create_dir_all(&workspace)?;
        std::fs::create_dir_all(&sibling)?;
        std::fs::create_dir_all(&data_root)?;
        let store =
            PersistenceBackend::Rust(SessionPersistence::new(&data_root, Encoding::Zstandard)?);
        let mut session = Session::open(SessionLocation::new(
            store,
            &workspace,
            "full-access-fs".into(),
            true,
        )?)?;
        session.commit(vec![
            json!({"type": "permission/preset", "data": {"preset": "danger-full-access"}}),
            json!({"type": "sandbox/mode", "data": {"mode": "danger-full-access"}}),
            json!({"type": "approval/policy", "data": {"policy": "never"}}),
        ])?;
        assert!(matches!(session.sandbox_mode()?, SandboxMode::FullAccess));

        let directory = paths::SearchDirectory::read(&mut session)
            .map_err(|failure| io::Error::other(failure.text))?;
        let cancel = Cancellation::default();
        let outside_file = sibling.join("nested").join("hello.txt");
        let outside_args = json!({
            "file_path": outside_file,
            "content": "hello full access"
        })
        .to_string();
        let write_reply = execute(
            &directory,
            &data_root,
            "write",
            &outside_args,
            &cancel,
            None,
        )?;
        assert!(
            write_reply.error.is_none(),
            "{}",
            write_reply
                .error
                .as_ref()
                .map_or("", |error| error.code.as_str())
        );
        assert_eq!(std::fs::read_to_string(&outside_file)?, "hello full access");

        let protected_file = data_root.join("blocked.txt");
        let protected_args = json!({
            "file_path": protected_file,
            "content": "should fail"
        })
        .to_string();
        let denied_reply = execute(
            &directory,
            &data_root,
            "write",
            &protected_args,
            &cancel,
            None,
        )?;
        assert_eq!(
            denied_reply.error.as_ref().map(|error| error.code.as_str()),
            Some("FS_SANDBOX_DENIED")
        );
        assert!(!protected_file.exists());
        Ok(())
    }
}
