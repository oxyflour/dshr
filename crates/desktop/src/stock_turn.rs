//! Read-only descriptors for the unmodified Windows 0.2.2-rc.5 distribution.
//! No model output, user sessions, executable handles or live generations.
//! The installed schedule/catalog parity test compares every field.
use crate::compatibility_host::{McpChannel, desktop_installation};
use dshr_agent_core::Cancellation;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

pub(super) const CATALOG: &str = include_str!("../compat/stock-turn.json");
const SCHEDULE: &str = include_str!("../compat/stock-schedule.json");

pub(super) fn commands(preset: Option<&str>, locked: bool) -> io::Result<Value> {
    let (goal, plan, compact) = crate::delegation_preferences::stock_command_flags(preset, locked)?;
    let mut commands: Vec<Value> =
        serde_json::from_str(include_str!("../compat/stock-commands.json"))?;
    commands.retain(|row| match row["name"].as_str() {
        Some("goal") => goal,
        Some("plan") => plan,
        Some("compact") => compact,
        Some("permission" | "export" | "feedback") => true,
        _ => false,
    });
    Ok(Value::Array(commands))
}

pub(super) fn input_skills(
    home: &Path,
    preset: Option<&str>,
    locked: bool,
) -> io::Result<dshr_agent_core::DesktopSkills> {
    if let Some(skills) = crate::delegation_preferences::stock_turn(home, preset, locked)?.skills {
        return Ok(skills);
    }
    // Minimal and unscoped sessions see the global Office and Windows providers.
    // This descriptor is for discovery only. It grants no model tool or filesystem roots.
    Ok(dshr_agent_core::DesktopSkills {
        executable: desktop_installation()?,
        home: home.join("official-desktop"),
        config: json!({"office":{"pythonEnvironment":"workspace-dependencies"}}),
    })
}

pub(super) async fn list_skills(
    skills: dshr_agent_core::DesktopSkills,
    workspace: &Path,
    current: Option<&Path>,
    session: &str,
) -> io::Result<Value> {
    let root = workspace.canonicalize()?;
    let cwd = current
        .filter(|path| {
            path.is_absolute()
                && path.is_dir()
                && path.canonicalize().is_ok_and(|dir| dir.starts_with(&root))
        })
        .unwrap_or(workspace);
    skills.list_for_input(session, cwd).await
}

fn only(directory: &Path, names: &[&str]) -> io::Result<bool> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let name = entry?.file_name();
        if !name.to_str().is_some_and(|s| names.contains(&s)) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Debug)]
pub(super) struct Profile {
    pub(super) mcp_patch: Option<String>,
}

fn resolve(home: &Path) -> io::Result<Option<Profile>> {
    let desktop = home.join("official-desktop");
    let profile = desktop.join("profiles/desktop");
    if !only(
        &desktop,
        &[
            "profiles",
            "agents",
            "storages",
            ".credentials.yaml",
            ".anonymous-user-id",
        ],
    )? || !only(&desktop.join("agents"), &["skills"])?
        || !only(
            &desktop.join("storages"),
            &["session_projcache", "workspace.json", "schedule.json"],
        )?
        || !only(
            &profile,
            &[
                "package.json",
                "cordis.yml",
                "cordis.patch.yml",
                "pnpm-workspace.yaml",
            ],
        )?
    {
        return Ok(None);
    }
    let mut stock: Value = serde_json::from_str(CATALOG)?;
    let patch = profile.join("cordis.patch.yml");
    let mut mcp_patch = None;
    match fs::read(&patch) {
        Ok(bytes) => {
            let digest = format!("{:x}", Sha256::digest(&bytes));
            if stock["profile"][1] != digest {
                let Some(enabled) =
                    dshr_plugin_host::profile::desktop_mcp_only_patch(&patch, &bytes)?
                else {
                    return Ok(None);
                };
                stock["profile"][1] = json!(digest);
                stock["mcpAvailable"] = json!(enabled);
                mcp_patch = enabled.then_some(digest);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    for (file, hash) in [
        ("package.json", &stock["profile"][0]),
        (
            "cordis.yml",
            &json!("c300dcf2ebc5f02062d6591268d29d3db6fe45e0cb138f5467276fe2ba06076e"),
        ),
    ] {
        match fs::read(profile.join(file)) {
            Ok(bytes) if format!("{:x}", Sha256::digest(&bytes)) == *hash => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => {
                return Ok(None);
            }
        }
    }
    // A previously resolved custom catalog must never inherit stock grants.
    match fs::read(home.join(crate::delegation_preferences::FILE)) {
        Ok(bytes) if serde_json::from_slice::<Value>(&bytes)? == stock => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => {
            return Ok(None);
        }
    }
    let exe = desktop_installation()?;
    let archive = exe
        .parent()
        .ok_or(io::ErrorKind::NotFound)?
        .join("resources/app.asar");
    crate::react_archive::Archive::open(&archive)?;
    Ok(Some(Profile { mcp_patch }))
}

pub(super) fn profile(home: &Path, preset: Option<&str>) -> Option<Profile> {
    matches!(
        preset,
        None | Some("minimal" | "standard" | "ptc" | "cordis")
    )
    .then(|| resolve(home).ok().flatten())
    .flatten()
}

pub(super) fn eligible(home: &Path, preset: Option<&str>) -> bool {
    profile(home, preset).is_some()
}

fn catalog(preset: Option<&str>) -> io::Result<Value> {
    if preset == Some("minimal") {
        return Ok(json!({"definitions":[],"instructions":[]}));
    }
    if !matches!(preset, None | Some("standard" | "ptc" | "cordis")) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(serde_json::from_str(SCHEDULE)?)
}

pub(super) fn verify_schedule(actual: &Value, preset: Option<&str>) -> io::Result<()> {
    let mut normalized = actual.clone();
    if let Some(rows) = normalized["definitions"].as_array_mut() {
        for row in rows {
            if let Some(obj) = row.as_object_mut() {
                obj.remove("generation");
            }
        }
    }
    if normalized != catalog(preset)? {
        return Err(io::Error::other("定时任务工具目录已变化，请重新发起回合。"));
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct ToolSource(pub async_channel::Sender<PendingConnection>);

pub(super) struct PendingConnection {
    pub(super) schedule: bool,
    cancel: Cancellation,
    deadline: Instant,
    reply: std::sync::mpsc::Sender<Option<McpChannel>>,
}

impl PendingConnection {
    pub(super) fn resolve(self, connect: impl FnOnce() -> Option<McpChannel>) {
        if self.cancel.check().is_ok() && Instant::now() < self.deadline {
            let _ = self.reply.send(connect());
        }
    }
}

impl ToolSource {
    pub(super) fn connect(&self, cancel: &Cancellation) -> io::Result<McpChannel> {
        self.connection(cancel, false)
    }

    fn connection(&self, cancel: &Cancellation, schedule: bool) -> io::Result<McpChannel> {
        cancel.check()?;
        let (reply, recv) = std::sync::mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(30);
        let closed = || io::Error::other("当前工具服务不可用。");
        self.0
            .try_send(PendingConnection {
                schedule,
                cancel: cancel.clone(),
                deadline,
                reply,
            })
            .map_err(|_| closed())?;
        loop {
            cancel.check()?;
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match recv.recv_timeout(Duration::from_millis(50)) {
                Ok(channel) => return channel.ok_or_else(closed),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(closed()),
            }
        }
    }

    pub(super) fn schedule(&self, mut request: Value, cancel: &Cancellation) -> io::Result<Value> {
        cancel.check()?;
        let preset = request["preset"].as_str();
        if request["operation"] == "catalog" {
            let mut value = catalog(preset)?;
            for (index, row) in value["definitions"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                row["generation"] = json!(index);
            }
            return Ok(value);
        }
        if request["operation"] != "execute"
            || !matches!(preset, None | Some("standard" | "cordis" | "ptc"))
        {
            return Err(io::Error::other("定时任务配置已变化，请重新发起回合。"));
        }
        // A menu row is never an execution capability. Resolve the current
        // tool and compare its full schema and instructions before dispatch.
        let channel = self.connection(cancel, true)?;
        let current = channel.request(
            json!({"operation":"catalog","includeSchedule":true,"onlySchedule":true,"preset":preset,
            "session":request["rootSession"],"workspace":request["workspace"]}),
            Some(Duration::from_secs(30)),
            cancel,
        )?;
        verify_schedule(&current, preset)?;
        let row = current["definitions"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == request["name"]))
            .ok_or(io::ErrorKind::PermissionDenied)?;
        request["generation"] = json!(
            row["generation"]
                .as_u64()
                .ok_or(io::ErrorKind::InvalidData)?
        );
        channel.request(request, None, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_or_cancelled_connections_never_start_a_service() {
        for expired in [false, true] {
            let cancel = Cancellation::default();
            let mut deadline = Instant::now();
            if !expired {
                deadline += Duration::from_secs(30);
                cancel.cancel();
            }
            let (reply, recv) = std::sync::mpsc::channel();
            PendingConnection {
                schedule: true,
                cancel,
                deadline,
                reply,
            }
            .resolve(|| panic!("stale request"));
            assert!(recv.recv().is_err());
        }
        assert!(catalog(Some("custom")).is_err());
    }
}
