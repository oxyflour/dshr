//! Translate a single validated registration set into the existing Core turn
//! contract. No Host, session copy or persisted grant cache is involved.
use super::*;
use crate::compatibility_host::desktop_installation;
use dshr_agent_core::Cancellation;
use dshr_plugin_host::{DesktopRegistrations, TurnBindings};
use serde_json::json;

pub(crate) struct TurnCatalog {
    pub runtime: PresetRuntime,
    pub services: TurnServices,
    pub lease: DesktopRegistrations,
}

pub(crate) struct TurnServices {
    pub manager: bool,
    pub schedule: Option<ScheduleSchema>,
    pub revision: Revision,
}

#[derive(Clone, Copy)]
pub(crate) enum ScheduleSchema {
    Bundled,
    Live,
}

/// Recheck all editable inputs before using a published external tool.
/// An observed revocation is permanent, even if the user restores the file.
pub(crate) struct Revision {
    path: std::path::PathBuf,
    hashes: Vec<Option<[u8; 32]>>,
    expired: std::sync::atomic::AtomicBool,
}

impl Revision {
    fn hashes(path: &Path) -> io::Result<Vec<Option<[u8; 32]>>> {
        ["package.json", "cordis.yml", "cordis.patch.yml"]
            .into_iter()
            .map(|name| {
                Ok(read_optional(&path.join(name))?.map(|bytes| Sha256::digest(bytes).into()))
            })
            .collect()
    }

    fn capture(home: &Path) -> io::Result<Self> {
        let path = home.join("official-desktop/profiles/desktop");
        Ok(Self {
            hashes: Self::hashes(&path)?,
            path,
            expired: false.into(),
        })
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        use std::sync::atomic::Ordering;
        if !Self::hashes(&self.path).is_ok_and(|hashes| hashes == self.hashes) {
            self.expired.store(true, Ordering::Release);
        }
        if self.expired.load(Ordering::Acquire) {
            return Err(io::Error::other("MCP 配置已变化，请重新发起回合。"));
        }
        Ok(())
    }
}

impl TurnCatalog {
    pub(crate) fn read(
        home: &Path,
        recorded: Option<&str>,
        locked: bool,
        cancel: &Cancellation,
    ) -> io::Result<Self> {
        cancel.check()?;
        let revision = Revision::capture(home)?;
        let executable = desktop_installation()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (lease, rows) = runtime.block_on(async {
            tokio::select! {
                () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                result = async {
                    let lease = DesktopRegistrations::open(dshr_agent_core::plugin_runtime(), &executable, home).await?;
                    let rows = lease.turn(recorded, locked).await?;
                    Ok::<_,io::Error>((lease,rows))
                } => result,
            }
        })?;
        cancel.check()?;
        let bundled = executable
            .with_file_name("resources")
            .join("runtime/primary-runtime")
            .is_dir();
        let scope = resolve(&rows, bundled)?;
        let plan = rows
            .raw("plan-mode")
            .and_then(|config| config["section"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let policy = rows
            .config("subagent-model-selection-settings")
            .filter(|config| config["enabled"] == true)
            .map(|config| serde_json::from_value(config["allowedModels"].clone()))
            .transpose()?;
        let default = (recorded.is_none() && !locked)
            .then(|| rows.selected.clone())
            .flatten();
        revision.check()?;
        let schedule = (rows.has("schedule") && rows.scoped("tool-schedule")).then(|| {
            if ["schedule", "tool-schedule"]
                .iter()
                .any(|id| rows.config(id).is_some_and(|c| c["configured"] == true))
            {
                ScheduleSchema::Live
            } else {
                ScheduleSchema::Bundled
            }
        });
        Ok(Self {
            runtime: bind_scope(
                home,
                scope,
                default,
                plan,
                object(&rows, "workspace-changes"),
                policy,
            )?,
            services: TurnServices {
                revision,
                schedule,
                manager: rows
                    .config("mcp-manager")
                    .is_some_and(|row| row["serversEnabled"] == true),
            },
            lease,
        })
    }
}

fn object(rows: &TurnBindings, id: &str) -> Option<Value> {
    rows.raw(id).map(|value| {
        if value.is_null() {
            json!({})
        } else {
            value.clone()
        }
    })
}

fn resolve(rows: &TurnBindings, bundled: bool) -> io::Result<PresetTools> {
    if !rows.has("tools") || !(rows.has("tool-executor-native") || rows.has("tool-executor-ptc")) {
        return Err(io::Error::other("当前预设没有可用的工具执行服务。"));
    }
    let mut native = BTreeSet::new();
    if let Some(config) = rows.config("tool-fs") {
        for name in ["read", "write", "edit"] {
            if config[name] == true {
                native.insert(name.into());
            }
        }
    }
    if rows.has("tool-fs-search") {
        native.extend(["glob".to_owned(), "grep".to_owned()]);
    }
    let workspace_dependencies = bundled
        && rows.raw("workspace-dependencies").is_some_and(|row| {
            row["source"] == json!({"__jsExpr":"process.env.DSH_PRIMARY_RUNTIME"})
                && row["root"]
                    == json!({"__jsExpr":"dshHomePath('dsh-runtimes', 'dsh-primary-runtime')"})
        });
    if workspace_dependencies {
        native.insert("load_workspace_dependencies".into());
    }
    let skills = if let Some(tool) = object(rows, "tool-skill") {
        let mut providers = json!({});
        for id in ["skill", "skill-filesystem", "skill-office", "skill-badge"] {
            if let Some(config) = object(rows, id) {
                providers[format!("@deepseek-ai/dsh-{id}")] = config;
            }
        }
        let mut config = crate::input_catalog::providers(providers, bundled)?;
        let obj = config.as_object_mut().unwrap();
        obj.remove("aclSkill");
        obj.entry("packagedPreset").or_insert(json!(false));
        obj.insert("tool".into(), tool);
        native.insert("skill".into());
        Some(config)
    } else {
        None
    };
    let office = if let (Some(tool), Some(kit)) =
        (object(rows, "tool-office"), object(rows, "office-kit"))
    {
        if !crate::input_catalog::literal(&kit)
            && kit != json!({"outputDirectory":{"__jsExpr":"dshHomePath('office-kit', 'outputs')"}})
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        native.extend(["office_render", "office_convert", "office_recalculate"].map(str::to_owned));
        Some(json!({"tool":tool,"kit":kit}))
    } else {
        None
    };
    let tools = delegation(rows)?;
    let ptc = if let Some(executor) = rows.raw("tool-executor-ptc") {
        // Only locked wire schemas are reusable. Membership comes from
        // this turn and cannot be inherited from another preset.
        let mut bindings: Vec<Value> =
            serde_json::from_str(include_str!("../../compat/ptc-subagent-schemas.json"))?;
        bindings.retain(|row| match row["name"].as_str() {
            Some("subagent") => tools.spawn_depth.is_some(),
            Some("subagent_fork") => tools.fork_depth.is_some(),
            Some("list_subagent_models") => tools.model_discovery,
            Some("list_agents" | "wait_agent" | "send_message") => tools.control,
            Some("interrupt_agent") => tools.interrupt,
            _ => false,
        });
        Some(PtcSettings {
            executor: executor.clone(),
            runtime: rows.raw("ptc-runtime").cloned().unwrap_or_default(),
            search: rows.raw("tool-fs-search").filter(|v| !v.is_null()).cloned(),
            subagent_bindings: bindings,
        })
    } else {
        None
    };
    Ok(PresetTools {
        native_tools: Some(native),
        tools,
        ptc,
        office,
        skills,
        workspace_dependencies,
        goal_tools: if rows.has("tool-goal") {
            ["get_goal", "create_goal", "update_goal"]
                .map(str::to_owned)
                .into()
        } else {
            BTreeSet::new()
        },
        team: rows
            .config("agent-team")
            .filter(|_| rows.has("tool-agent-team"))
            .cloned(),
        todo_parallel: rows
            .config("tool-todo")
            .and_then(|c| c["allowParallelInProgress"].as_bool()),
        present_max_files: rows
            .config("present")
            .and_then(|c| c["maxFiles"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0),
        questions: rows.config("tool-ask-user").cloned(),
        shell: shell(rows)?,
        web: web(rows)?,
        ..Default::default()
    })
}

fn delegation(rows: &TurnBindings) -> io::Result<InteractiveSubagentTools> {
    let Some(service) = rows.config("subagent") else {
        return Ok(InteractiveSubagentTools {
            max_active: 8,
            ..Default::default()
        });
    };
    let max_active = service["maxActiveSubagents"]
        .as_u64()
        .filter(|n| (1..1u64 << 53).contains(n))
        .ok_or(io::ErrorKind::InvalidData)? as usize;
    let binding = |id: &str, kind: &str, name: &str| {
        let row = rows.raw(id)?;
        let provider = rows.raw(&format!("subagent-{kind}-in-process"))?;
        if row["provider"] != kind
            || provider["providerName"] != kind
            || row["toolName"] != name
            || row.as_object()?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "provider" | "toolName" | "maxDepth" | "modelDiscovery" | "modelSelection"
                )
            })
            || (kind == "fork" && (row["modelDiscovery"] == true || row["modelSelection"] == true))
        {
            return None;
        }
        let depth = row
            .get("maxDepth")
            .unwrap_or(&service["maxDepth"])
            .as_u64()?;
        (depth <= 1).then_some((depth, row))
    };
    let spawn = binding("tool-subagent", "spawn", "subagent");
    let control = rows.config("tool-subagent-control");
    Ok(InteractiveSubagentTools {
        max_active,
        spawn_depth: spawn.map(|v| v.0),
        fork_depth: binding("tool-subagent-fork", "fork", "subagent_fork").map(|v| v.0),
        control: control.is_some(),
        interrupt: control.is_some_and(|c| c["interrupt"] == true),
        spawn_model_selection: spawn.is_some_and(|(_, c)| c["modelSelection"] == true),
        model_discovery: spawn.is_some_and(|(_, c)| c["modelDiscovery"] == true),
    })
}

fn shell(rows: &TurnBindings) -> io::Result<Option<DesktopShellConfig>> {
    let persistent = rows.has("persistent-pwsh");
    let mut ids = vec!["subprocess", "sandbox"];
    let mut tools = vec!["pwsh"];
    if persistent {
        if !rows
            .raw("terminal-pwsh")
            .is_some_and(|v| v["shellDialect"] == "pwsh")
        {
            return Ok(None);
        }
        ids.extend(["pty", "terminal-pwsh", "persistent-pwsh"]);
    } else if rows.has("tool-pwsh") {
        ids.extend(["pwsh-sandbox", "shell-env", "tool-pwsh"]);
        if rows.has("tool-jobs") {
            ids.extend(["jobs", "tool-jobs"]);
            tools.extend(["job_list", "job_output", "job_kill"]);
            if rows.has("job-controller") {
                ids.push("job-controller");
            }
        }
    } else {
        return Ok(None);
    }
    let mut mounts = json!({});
    for id in ids {
        let Some(config) = rows.raw(id) else {
            return Ok(None);
        };
        mounts[id] = config.clone();
    }
    Ok(Some(serde_json::from_value(
        json!({"tools":tools,"mounts":mounts,
        "persistent":persistent,"timeoutPolicy":rows.has("timeout-policy")}),
    )?))
}

fn web(rows: &TurnBindings) -> io::Result<Option<DesktopWebConfig>> {
    let (Some(service), Some(tool)) = (rows.config("web"), rows.config("tool-web")) else {
        return Ok(None);
    };
    let fetch =
        tool["fetch"] == true && (rows.has("web-fetch-http") || rows.has("web-deepseek-api"));
    let search =
        tool["search"] == true && (rows.has("web-search-deepseek") || rows.has("web-deepseek-api"));
    if !fetch && !search {
        return Ok(None);
    }
    Ok(Some(serde_json::from_value(json!({
        "tool":rows.raw("tool-web"),"fetchEnabled":fetch,"searchEnabled":search,
        "fetch":object(rows,"web-fetch-http").filter(|_|fetch),
        "search":rows.config("web-search-deepseek").filter(|_|search),
        "api":rows.config("web-deepseek-api"),"fetchProvider":service["fetchProvider"],
        "searchProvider":service["searchProvider"],"timeoutPolicy":rows.has("timeout-policy")
    }))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidated_revision_never_reopens() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let revision = Revision::capture(dir.path())?;
        revision.check()?;
        fs::create_dir_all(&revision.path)?;
        let patch = revision.path.join("cordis.patch.yml");
        fs::write(&patch, "[]")?;
        assert!(revision.check().is_err());
        fs::remove_file(patch)?;
        assert!(revision.check().is_err());
        Revision::capture(dir.path())?.check()
    }

    #[test]
    #[ignore = "requires locked Windows Desktop"]
    fn installed_turn_bindings_without_host() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let cancel = Cancellation::default();
        let catalog = TurnCatalog::read(home, None, false, &cancel)?;
        assert_eq!(catalog.runtime.default_preset.as_deref(), Some("standard"));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let snapshot: Snapshot = serde_json::from_str(crate::stock_turn::CATALOG)?;
        let read =
            |preset: Option<&str>, locked| runtime.block_on(catalog.lease.turn(preset, locked));
        for (id, expected) in snapshot.presets {
            let rows = read(Some(&id), true)?;
            let actual = resolve(&rows, true)?;
            assert_eq!(actual.native_tools, expected.native_tools, "{id}");
            assert_eq!(actual.goal_tools, expected.goal_tools, "{id}");
            assert_eq!(
                serde_json::to_value(actual.tools)?,
                serde_json::to_value(expected.tools)?,
                "{id}"
            );
            assert_eq!(actual.questions, expected.questions, "{id}");
            assert_eq!(actual.team, expected.team, "{id}");
            assert_eq!(actual.todo_parallel, expected.todo_parallel, "{id}");
            assert_eq!(actual.present_max_files, expected.present_max_files, "{id}");
            assert_eq!(
                actual.workspace_dependencies, expected.workspace_dependencies,
                "{id}"
            );
            assert_eq!(actual.skills, expected.skills, "{id}");
            assert_eq!(actual.office, expected.office, "{id}");
            assert!(actual.shell == expected.shell, "{id} shell");
            let web = |config: Option<DesktopWebConfig>| {
                config.map(|c| {
                    json!([
                        c.grants().collect::<Vec<_>>(),
                        c.fetch,
                        c.search,
                        c.api,
                        c.tool,
                        c.timeout_policy
                    ])
                })
            };
            assert_eq!(web(actual.web), web(expected.web), "{id}");
            let ptc = |config: Option<PtcSettings>| {
                config.map(|c| json!([c.executor, c.runtime, c.search, c.subagent_bindings]))
            };
            assert_eq!(ptc(actual.ptc), ptc(expected.ptc), "{id}");
            assert_eq!(
                rows.raw("plan-mode").map(|c| c["section"].clone()),
                expected.plan_section.map(Value::String),
                "{id}"
            );
            assert_eq!(rows.scoped("tool-schedule"), id != "minimal");
        }
        let dir = home.join("official-desktop/profiles/desktop");
        fs::create_dir_all(&dir)?;
        let patch = dir.join("cordis.patch.yml");
        fs::write(&patch, "- id: agent-preset-registry\n  config: {default: standard, selectedDefault: minimal}\n")?;
        assert_eq!(read(None, false)?.selected.as_deref(), Some("minimal"));
        assert_eq!(read(Some("standard"), false)?.selected.as_deref(), Some("standard"));
        assert!(read(None, true)?.selected.is_none());
        assert_eq!(menu(home)?.default_preset.as_deref(), Some("minimal"));
        let custom = r#"
- id: agent-preset-registry
  config: { default: custom }
- insert:
    - id: preset-custom
      name: '@deepseek-ai/dsh-agent-preset'
      config:
        id: custom
        plugins:
          - id: tool-fs
            name: '@deepseek-ai/dsh-tool-fs'
            config: { read: true, write: false, edit: false }
          - id: tool-ask-user
            name: '@deepseek-ai/dsh-tool-ask-user'
            config: { mode: timed, timeout: 65 }
"#;
        fs::write(&patch, custom)?;
        let turn = TurnCatalog::read(home, None, false, &cancel)?;
        assert_eq!(turn.runtime.default_preset.as_deref(), Some("custom"));
        let allowed = turn.runtime.native_tools.unwrap();
        assert!(
            allowed.contains("read") && !allowed.contains("write") && !allowed.contains("edit")
        );
        assert_eq!(
            turn.runtime.questions.unwrap().config,
            json!({"mode":"timed","timeout":65})
        );
        assert!(
            turn.services.schedule.is_none()
                && !turn.services.manager
                && turn.runtime.shell.is_none()
                && turn.runtime.web.is_none()
        );
        assert!(read(None, true)?.selected.is_none());
        assert!(read(Some("unknown"), true).is_err());
        fs::write(
            &patch,
            format!("{custom}\n- id: user-questions\n  disabled: true\n"),
        )?;
        assert!(resolve(&read(None, false)?, true)?.questions.is_none());
        for change in [
            custom.replace("dsh-tool-fs'", "dsh-tool-web'"),
            custom.replace("read: true", "read: !!js process.exit()"),
        ] {
            fs::write(&patch, change)?;
            assert!(read(None, false).is_err());
        }
        fs::write(&patch, custom)?;
        assert!(read(None, false)?.has("tool-fs"));
        assert!(!home.join(FILE).exists() && !home.join("sessions").exists());
        Ok(())
    }
}
