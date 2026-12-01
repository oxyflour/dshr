use std::path::{Path, PathBuf};
use std::{env, io};

use dshr_agent_core::{ApprovalPolicy, PermissionConfig, PermissionPreset, SandboxMode};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::Value;

const SANDBOX_ENV: &str = "process.env.DSH_PERMISSION_MODE ?? 'workspace-write'";
const APPROVAL_ENV: &str = "(process.env.DSH_PERMISSION_MODE ?? 'workspace-write') === 'danger-full-access' ? 'never' : 'ask'";
const HEADLESS_ROOTS: &str = "ctx.headlessStartup.additionalWritableRoots";

pub(crate) fn additional_writable_roots(
    plan: Option<&ProfilePlan>,
    cli_roots: &[PathBuf],
) -> io::Result<Vec<PathBuf>> {
    let entry = active(plan, "sandbox-policy", "@deepseek-ai/dsh-sandbox-policy")?;
    let mut roots = match entry.and_then(|config| config.get("additionalWritableRoots")) {
        Some(value) if value["__jsExpr"] == HEADLESS_ROOTS => cli_roots.to_vec(),
        Some(Value::Array(paths)) => paths
            .iter()
            .map(|path| {
                path.as_str().map(PathBuf::from).ok_or_else(|| {
                    invalid(
                        "sandbox-policy additionalWritableRoots must be absolute directory paths",
                    )
                })
            })
            .collect::<io::Result<Vec<_>>>()?,
        None if plan.is_none() => cli_roots.to_vec(),
        None => Vec::new(),
        Some(_) => {
            return Err(invalid(
                "sandbox-policy additionalWritableRoots requires a literal list or the locked headless expression",
            ));
        }
    };
    if roots
        .iter()
        .chain(cli_roots)
        .any(|path| !absolute_file_root(path))
    {
        return Err(invalid(
            "--add-dir and sandbox-policy additionalWritableRoots require absolute directory paths",
        ));
    }
    if cli_roots.iter().any(|path| {
        !roots
            .iter()
            .any(|root| root.as_os_str() == path.as_os_str())
    }) {
        return Err(invalid(
            "headless --add-dir requires the sandbox-policy row to include headlessStartup.additionalWritableRoots; check the profile overlays",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    roots.retain(|root| seen.insert(root.as_os_str().to_owned()));
    Ok(roots)
}

fn absolute_file_root(path: &Path) -> bool {
    path.is_absolute()
        && dshr_agent_core::win_file::supported_path(path)
        && path.to_str().is_some_and(|text| !text.contains('\0'))
}

pub(crate) fn config(plan: Option<&ProfilePlan>) -> io::Result<PermissionConfig> {
    let environment = match env::var("DSH_PERMISSION_MODE") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => return Err(invalid("DSH_PERMISSION_MODE must be Unicode")),
    };
    let sandbox_entry = active(plan, "sandbox-policy", "@deepseek-ai/dsh-sandbox-policy")?;
    let sandbox = match sandbox_entry.and_then(|entry| entry.get("mode")) {
        Some(Value::String(mode)) => mode.parse()?,
        Some(value) if value["__jsExpr"] == SANDBOX_ENV => environment
            .as_deref()
            .unwrap_or("workspace-write")
            .parse()?,
        Some(_) => {
            return Err(invalid(
                "sandbox-policy mode requires a literal or the locked default",
            ));
        }
        None if sandbox_entry.is_some() => SandboxMode::ReadOnly,
        None => environment
            .as_deref()
            .unwrap_or("workspace-write")
            .parse()?,
    };
    let approval_entry = active(plan, "approval", "@deepseek-ai/dsh-user-approval")?;
    let approval = match approval_entry.and_then(|entry| entry.get("policy")) {
        Some(Value::String(policy)) => policy.parse()?,
        Some(value)
            if value["__jsExpr"] == APPROVAL_ENV
                && environment.as_deref() == Some("danger-full-access") =>
        {
            ApprovalPolicy::Never
        }
        Some(value) if value["__jsExpr"] == APPROVAL_ENV => ApprovalPolicy::Ask,
        Some(_) => {
            return Err(invalid(
                "approval policy requires a literal or the locked default",
            ));
        }
        None => ApprovalPolicy::Ask,
    };
    let configured = active(plan, "permission", "@deepseek-ai/dsh-permission-presets")?;
    let presets = match (configured, plan) {
        (Some(entry), Some(plan)) => read_presets(entry, plan)?,
        (_, None) => builtin_presets(true),
        _ => Vec::new(),
    };
    let inferred = || {
        presets
            .iter()
            .position(|preset| preset.sandbox == sandbox && preset.approval == approval)
    };
    let default_preset = match configured.and_then(|entry| entry.get("defaultPreset")) {
        Some(Value::String(name)) => Some(
            presets
                .iter()
                .position(|preset| preset.name == *name)
                .ok_or_else(|| invalid(format!("unknown default permission preset {name:?}")))?,
        ),
        None | Some(Value::Null) => {
            let index = inferred();
            if configured.is_some() && index.is_none() {
                return Err(invalid(
                    "composed sandbox and approval defaults match no preset; configure defaultPreset explicitly",
                ));
            }
            index
        }
        _ => {
            return Err(invalid(
                "permission defaultPreset must be a literal preset name",
            ));
        }
    };
    Ok(PermissionConfig {
        presets,
        default_preset,
        sandbox,
        approval,
        persist_defaults: configured.is_some()
            || sandbox != SandboxMode::WorkspaceWrite
            || approval != ApprovalPolicy::Ask,
    })
}

fn active<'a>(
    plan: Option<&'a ProfilePlan>,
    id: &str,
    package: &str,
) -> io::Result<Option<&'a Value>> {
    let Some(entry) =
        plan.and_then(|plan| plan.entries.iter().rev().find(|entry| entry["id"] == id))
    else {
        return Ok(None);
    };
    if entry["disabled"] == true {
        return Ok(None);
    }
    if !matches!(&entry["disabled"], Value::Bool(false) | Value::Null) || entry["name"] != package {
        return Err(invalid(format!(
            "permission configuration requires an enabled {package} entry"
        )));
    }
    let config = &entry["config"];
    if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
        return Err(invalid(format!("{id} requires literal configuration")));
    }
    Ok(Some(config))
}

fn builtin_presets(include_read_only: bool) -> Vec<PermissionPreset> {
    [
        ("read-only", SandboxMode::ReadOnly, ApprovalPolicy::Ask),
        (
            "workspace-write",
            SandboxMode::WorkspaceWrite,
            ApprovalPolicy::Ask,
        ),
        (
            "danger-full-access",
            SandboxMode::FullAccess,
            ApprovalPolicy::Never,
        ),
    ]
    .into_iter()
    .filter(|(_, sandbox, _)| *sandbox != SandboxMode::ReadOnly || include_read_only)
    .map(|(name, sandbox, approval)| PermissionPreset {
        name: name.to_owned(),
        sandbox,
        approval,
    })
    .collect()
}

fn read_presets(entry: &Value, plan: &ProfilePlan) -> io::Result<Vec<PermissionPreset>> {
    let Some(table) = entry.get("presets") else {
        return Ok(builtin_presets(false));
    };
    let table = table
        .as_object()
        .ok_or_else(|| invalid("permission presets must be a literal mapping"))?;
    let mut names: Vec<_> = plan
        .permission_preset_order()
        .unwrap_or_default()
        .iter()
        .collect();
    if names.len() != table.len() {
        return Err(invalid(
            "permission presets must preserve their declared order",
        ));
    }
    // Object.entries enumerates canonical array indices before other keys.
    names.sort_by_key(|name| {
        name.parse::<u32>()
            .ok()
            .filter(|number| number.to_string() == **name)
            .unwrap_or(u32::MAX)
    });
    names
        .into_iter()
        .map(|name| {
            if name.trim().is_empty() || matches!(name.as_str(), "auto" | "custom") {
                return Err(invalid(format!(
                    "permission preset name {name:?} is reserved or empty"
                )));
            }
            let bundle = table
                .get(name)
                .ok_or_else(|| invalid("preset order refers to an unknown entry"))?;
            let sandbox = bundle["sandbox"]
                .as_str()
                .ok_or_else(|| {
                    invalid(format!(
                        "permission preset {name:?} requires a sandbox mode"
                    ))
                })?
                .parse()?;
            let approval = bundle["approval"]
                .as_str()
                .ok_or_else(|| {
                    invalid(format!(
                        "permission preset {name:?} requires an approval policy"
                    ))
                })?
                .parse()?;
            Ok(PermissionPreset {
                name: name.clone(),
                sandbox,
                approval,
            })
        })
        .collect()
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
