use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::Path,
};

use dshr_agent_core::{ChildModelRoute, InteractiveSubagentTools};
use dshr_plugin_host::{DesktopShellConfig, DesktopWebConfig};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[cfg(test)]
pub(super) const FILE: &str = "desktop-subagents.json";

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    profile: [Option<String>; 2],
    tools: InteractiveSubagentTools,
    #[serde(default, rename = "mcpAvailable")]
    mcp_available: Option<bool>,
    #[serde(default, rename = "goalTools")]
    goal_tools: Option<BTreeSet<String>>,
    #[serde(default, rename = "goalCommand")]
    goal_command: Option<bool>,
    #[serde(default, rename = "teamCatalog")]
    team_catalog: bool,
    #[serde(default)]
    team: Option<Value>,
    #[serde(default, rename = "sessionExport")]
    session_export: Option<bool>,
    #[serde(default, rename = "sessionFeedback")]
    session_feedback: Option<bool>,
    #[serde(default, rename = "feedbackCommand")]
    feedback_command: Option<bool>,
    #[serde(default, rename = "workspaceOpen")]
    workspace_open: Option<bool>,
    #[serde(default, rename = "compactCatalog")]
    compact_catalog: bool,
    #[serde(default, rename = "compactPolicy")]
    compact_policy: Option<Value>,
    #[serde(default, rename = "planCatalog")]
    plan_catalog: bool,
    #[serde(default, rename = "planSection")]
    plan_section: Option<String>,
    #[serde(default, rename = "todoParallel")]
    todo_parallel: Option<bool>,
    #[serde(default)]
    questions: Option<Value>,
    #[serde(default, alias = "webFetch")]
    web: Option<DesktopWebConfig>,
    #[serde(default, rename = "webApiCatalog")]
    web_catalog: bool,
    #[serde(default)]
    shell: Option<DesktopShellConfig>,
    #[serde(default, rename = "shellCatalog")]
    shell_catalog: bool,
    #[serde(default, rename = "persistentShellCatalog")]
    persistent_shell_catalog: bool,
    #[serde(default, rename = "jobControllerCatalog")]
    job_controller_catalog: bool,
    #[serde(default, rename = "webCatalog")]
    _legacy_web_catalog: bool,
    #[serde(default, rename = "webFetchCatalog")]
    _legacy_web_fetch_catalog: bool,
    #[serde(default, rename = "allowedModels")]
    allowed_models: Option<Vec<ChildModelRoute>>,
    #[serde(default)]
    presets: HashMap<String, PresetTools>,
    #[serde(default, rename = "defaultPreset")]
    default_preset: Option<String>,
    #[serde(default, rename = "presetOrder")]
    preset_order: Option<Vec<String>>,
    #[serde(default, rename = "codingTools")]
    coding_tools: bool,
    #[serde(default, rename = "programCatalog")]
    program_catalog: bool,
    #[serde(default, rename = "programSearchCatalog")]
    program_search_catalog: bool,
    #[serde(default, rename = "presentCatalog")]
    present_catalog: bool,
    #[serde(default, rename = "presentMaxFiles")]
    present_max_files: Option<usize>,
    #[serde(default, rename = "workspaceChangesCatalog")]
    workspace_changes_catalog: bool,
    #[serde(default, rename = "workspaceChanges")]
    workspace_changes: Option<Value>,
    #[serde(default, rename = "skillCatalog")]
    skill_catalog: bool,
    #[serde(default, rename = "workspaceDependencyCatalog")]
    workspace_dependency_catalog: bool,
    #[serde(default, rename = "officeCatalog")]
    office_catalog: bool,
    #[serde(default)]
    office: Option<Value>,
    #[serde(default, rename = "workspaceDependencies")]
    workspace_dependencies: bool,
    #[serde(default)]
    skills: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetTools {
    #[cfg(test)]
    name: Option<String>,
    tools: InteractiveSubagentTools,
    #[serde(default, rename = "goalTools")]
    goal_tools: BTreeSet<String>,
    #[cfg(test)]
    #[serde(default, rename = "goalCommand")]
    goal_command: bool,
    #[serde(default)]
    team: Option<Value>,
    #[cfg(test)]
    #[serde(default, rename = "compactPolicy")]
    compact_policy: Option<Value>,
    #[cfg(test)]
    #[serde(default, rename = "planSection")]
    plan_section: Option<String>,
    #[serde(default, rename = "todoParallel")]
    todo_parallel: Option<bool>,
    #[serde(default, rename = "presentMaxFiles")]
    present_max_files: Option<usize>,
    #[serde(default)]
    questions: Option<Value>,
    #[serde(default, alias = "webFetch")]
    web: Option<DesktopWebConfig>,
    #[serde(default)]
    shell: Option<DesktopShellConfig>,
    #[serde(default, rename = "nativeTools")]
    native_tools: Option<BTreeSet<String>>,
    #[serde(default)]
    ptc: Option<PtcSettings>,
    #[serde(default)]
    skills: Option<Value>,
    #[serde(default, rename = "workspaceDependencies")]
    workspace_dependencies: bool,
    #[serde(default)]
    office: Option<Value>,
}

#[derive(Deserialize)]
struct PtcSettings {
    executor: Value,
    runtime: Value,
    #[serde(default)]
    search: Option<Value>,
    #[serde(default, rename = "subagentBindings")]
    subagent_bindings: Vec<Value>,
}

#[derive(Default)]
pub(super) struct PresetMenu {
    pub default_preset: Option<String>,
    pub options: Vec<(String, String)>,
    pub coding_tools: bool,
    pub session_export: Option<bool>,
    pub session_feedback: Option<bool>,
    pub feedback_command: Option<bool>,
    pub workspace_open: Option<bool>,
    pub base_plan: bool,
    pub plans: BTreeSet<String>,
    base_team: Option<bool>,
    preset_teams: HashMap<String, bool>,
}

impl PresetMenu {
    pub(super) fn team_default(&self, preset: Option<&str>, locked: bool) -> Option<bool> {
        let selected = preset.or(self.default_preset.as_deref().filter(|_| !locked));
        match selected {
            Some(id) => self.preset_teams.get(id).copied(),
            None => self.base_team,
        }
    }
}

#[derive(Default)]
pub(super) struct PresetRuntime {
    pub default_preset: Option<String>,
    pub native_tools: Option<BTreeSet<String>>,
    pub goal_tools: BTreeSet<String>,
    pub team: Option<dshr_agent_core::InteractiveTeam>,
    pub plan_section: Option<String>,
    pub todo_parallel: Option<bool>,
    pub present_max_files: Option<usize>,
    pub workspace_changes: Option<dshr_agent_core::DesktopWorkspaceChanges>,
    pub skills: Option<dshr_agent_core::DesktopSkills>,
    pub workspace_dependencies: Option<dshr_agent_core::DesktopWorkspaceDependencies>,
    pub office: Option<dshr_agent_core::DesktopOffice>,
    pub questions: Option<dshr_agent_core::InteractiveQuestions>,
    pub web: Option<dshr_agent_core::InteractiveWeb>,
    pub shell: Option<dshr_agent_core::InteractiveShell>,
    pub tools: InteractiveSubagentTools,
    pub policy: Option<Vec<ChildModelRoute>>,
    pub ptc: Option<dshr_agent_core::InteractivePtc>,
}

// These rows are menu metadata only. Tool grants are resolved separately at
// turn admission. Apply the same local patch layer as the rest of the UI.
fn builtin_menu(home: &Path) -> io::Result<PresetMenu> {
    use dshr_plugin_host::profile::{active_builtin_override, local_builtin_overrides};
    const REGISTRY: (&str, &str) = (
        "agent-preset-registry",
        "@deepseek-ai/dsh-agent-preset-registry",
    );
    const TEAM: (&str, &str) = ("agent-team", "@deepseek-ai/dsh-agent-team");
    const OPEN: (&str, &str) = ("open-in-app", "@deepseek-ai/dsh-host-open-in-app");
    const PRESET: &str = "@deepseek-ai/dsh-agent-preset";
    let path = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
    let entries = local_builtin_overrides(
        &path,
        &[
            REGISTRY,
            TEAM,
            OPEN,
            ("preset-standard", PRESET),
            ("preset-ptc", PRESET),
            ("preset-minimal", PRESET),
            ("preset-cordis", PRESET),
        ],
    )?;
    let active = |key| active_builtin_override(&entries, key);
    let team = active(TEAM).map(|row| row["config"]["defaultEnabled"].as_bool().unwrap_or(false));
    let mut menu = PresetMenu {
        coding_tools: true,
        base_team: team,
        workspace_open: Some(active(OPEN).is_some()),
        ..Default::default()
    };
    if let Some(registry) = active(REGISTRY) {
        let preferred = preferred_preset(&registry["config"])?;
        let mut rows = Vec::new();
        for (index, id) in ["standard", "ptc", "minimal", "cordis"]
            .into_iter()
            .enumerate()
        {
            let Some(row) = active_builtin_override(&entries, (&format!("preset-{id}"), PRESET))
            else {
                continue;
            };
            let config = &row["config"];
            if config["id"].as_str().is_some_and(|current| current != id) {
                continue;
            }
            let label = config["name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| preset_label(id));
            rows.push((
                config["order"].as_i64().unwrap_or(index as i64 + 1),
                (id.to_owned(), label),
            ));
            if let Some(team) = team {
                menu.preset_teams.insert(id.into(), team);
            }
        }
        rows.sort_by_key(|(order, _)| *order);
        menu.options = rows.into_iter().map(|(_, option)| option).collect();
        menu.default_preset = menu
            .options
            .iter()
            .find(|(id, _)| id == preferred)
            .or_else(|| menu.options.first())
            .map(|(id, _)| id.clone());
    }
    Ok(menu)
}

fn preferred_preset(config: &Value) -> io::Result<&str> {
    let default = config.get("default").unwrap_or(&Value::Null);
    let selected = config
        .get("selectedDefault")
        .filter(|id| !id.is_null())
        .unwrap_or(default);
    match selected {
        Value::Null => Ok("standard"),
        Value::String(id) if !id.is_empty() => Ok(id),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

mod menu;
pub(super) use menu::{menu, settings_roster};

#[cfg(test)]
pub(super) fn comparison_menu(home: &Path) -> io::Result<PresetMenu> {
    let snapshot = load_snapshot(home)?.ok_or(io::ErrorKind::NotFound)?;
    let options = snapshot
        .preset_order
        .into_iter()
        .flatten()
        .filter_map(|id| {
            let row = snapshot.presets.get(&id)?;
            if !snapshot.coding_tools
                && row.name.is_none()
                && matches!(id.as_str(), "minimal" | "ptc")
            {
                return None;
            }
            let label = row.name.clone().unwrap_or_else(|| preset_label(&id));
            Some((id, label))
        })
        .collect();
    Ok(PresetMenu {
        default_preset: snapshot.default_preset,
        base_team: snapshot
            .team
            .as_ref()
            .and_then(|team| team["defaultEnabled"].as_bool()),
        preset_teams: snapshot
            .presets
            .iter()
            .filter_map(|(id, row)| {
                Some((id.clone(), row.team.as_ref()?["defaultEnabled"].as_bool()?))
            })
            .collect(),
        options,
        coding_tools: snapshot.coding_tools,
        session_export: snapshot.session_export,
        session_feedback: snapshot.session_feedback,
        feedback_command: snapshot.feedback_command,
        workspace_open: snapshot.workspace_open,
        base_plan: snapshot.plan_section.is_some(),
        plans: snapshot
            .presets
            .iter()
            .filter(|(_, row)| row.plan_section.is_some())
            .map(|(id, _)| id.clone())
            .collect(),
    })
}

#[cfg(test)]
pub(super) fn wait_for_catalog(
    home: &Path,
    host: &crate::compatibility_host::McpChannel,
    cancellation: &dshr_agent_core::Cancellation,
) -> io::Result<()> {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    while !catalog_ready(home) && !host.is_closed() && Instant::now() < deadline {
        cancellation.check()?;
        thread::sleep(Duration::from_millis(25));
    }
    cancellation.check()?;
    if !catalog_ready(home) {
        return Err(io::Error::other(
            "工具目录读取失败，无法确认当前可用的工具。",
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn catalog_ready(home: &Path) -> bool {
    load_snapshot(home).ok().flatten().is_some_and(|snapshot| {
        snapshot.preset_order.is_some()
            && snapshot.goal_tools.is_some()
            && snapshot.goal_command.is_some()
            && snapshot.team_catalog
            && snapshot.compact_catalog
            && snapshot.plan_catalog
            && snapshot.program_catalog
            && snapshot.program_search_catalog
            && snapshot.web_catalog
            && snapshot.shell_catalog
            && snapshot.persistent_shell_catalog
            && snapshot.job_controller_catalog
            && snapshot.present_catalog
            && snapshot.workspace_changes_catalog
            && snapshot.skill_catalog
            && snapshot.workspace_dependency_catalog
            && snapshot.office_catalog
            && snapshot.mcp_available.is_some()
    })
}

#[cfg(test)]
pub(super) fn mcp_available(home: &Path) -> io::Result<bool> {
    Ok(load_snapshot(home)?.is_some_and(|snapshot| snapshot.mcp_available == Some(true)))
}

#[cfg(test)]
fn command_snapshot(home: &Path, _recorded: Option<&str>) -> io::Result<Option<Snapshot>> {
    load_snapshot(home)
}

#[cfg(test)]
pub(super) fn goal_command_available(
    home: &Path,
    recorded: Option<&str>,
    locked: bool,
) -> io::Result<Option<bool>> {
    let Some(snapshot) = command_snapshot(home, recorded)? else {
        return Ok(None);
    };
    Ok(snapshot.goal_command.map(|global| {
        let selected = snapshot.selected(recorded, locked);
        match selected {
            None => global,
            Some(id) => snapshot.presets.get(id).is_some_and(|row| row.goal_command),
        }
    }))
}

#[cfg(test)]
pub(super) fn compact_policy(
    home: &Path,
    recorded: Option<&str>,
    locked: bool,
) -> io::Result<Option<Value>> {
    let Some(snapshot) = command_snapshot(home, recorded)? else {
        return Ok(None);
    };
    Ok(match snapshot.selected(recorded, locked) {
        None => snapshot.compact_policy,
        Some(id) => snapshot
            .presets
            .get(id)
            .and_then(|row| row.compact_policy.clone()),
    })
}

#[cfg(test)]
pub(super) fn plan_section(
    home: &Path,
    recorded: Option<&str>,
    locked: bool,
) -> io::Result<Option<String>> {
    let Some(snapshot) = command_snapshot(home, recorded)? else {
        return Ok(None);
    };
    Ok(snapshot
        .scoped_plan_section(recorded, locked)
        .map(str::to_owned))
}

#[cfg(test)]
impl Snapshot {
    fn scoped_plan_section(&self, recorded: Option<&str>, locked: bool) -> Option<&str> {
        match self.selected(recorded, locked) {
            None => self.plan_section.as_deref(),
            Some(id) => self
                .presets
                .get(id)
                .and_then(|row| row.plan_section.as_deref()),
        }
    }
    fn selected<'a>(&'a self, recorded: Option<&'a str>, locked: bool) -> Option<&'a str> {
        recorded.or(if locked {
            None
        } else {
            self.default_preset.as_deref()
        })
    }
}

#[cfg(test)]
pub(super) fn resolve_turn(
    home: &Path,
    recorded: Option<&str>,
    locked: bool,
) -> io::Result<PresetRuntime> {
    let Some(snapshot) = load_snapshot(home)? else {
        return Ok(PresetRuntime::default());
    };
    resolve_snapshot(home, recorded, locked, snapshot)
}

mod live;
pub(super) use live::{Revision, ScheduleSchema, TurnCatalog, TurnServices};

#[cfg(test)]
fn resolve_snapshot(
    home: &Path,
    recorded: Option<&str>,
    locked: bool,
    mut snapshot: Snapshot,
) -> io::Result<PresetRuntime> {
    let plan_section = snapshot
        .scoped_plan_section(recorded, locked)
        .map(str::to_owned);
    let default_preset = (!locked && recorded.is_none())
        .then_some(snapshot.default_preset)
        .flatten();
    let selected = recorded.or(default_preset.as_deref());
    let scope = match selected {
        None => PresetTools {
            tools: snapshot.tools,
            goal_tools: snapshot.goal_tools.unwrap_or_default(),
            team: snapshot.team,
            todo_parallel: snapshot.todo_parallel,
            present_max_files: snapshot.present_max_files,
            questions: snapshot.questions,
            web: snapshot.web,
            shell: snapshot.shell,
            skills: snapshot.skills,
            workspace_dependencies: snapshot.workspace_dependencies,
            office: snapshot.office,
            ..Default::default()
        },
        Some(id) => snapshot.presets.remove(id).unwrap_or_default(),
    };
    bind_scope(
        home,
        scope,
        default_preset,
        plan_section,
        snapshot.workspace_changes,
        snapshot.allowed_models,
    )
}

fn bind_scope(
    home: &Path,
    scope: PresetTools,
    default_preset: Option<String>,
    plan_section: Option<String>,
    workspace_changes: Option<Value>,
    policy: Option<Vec<ChildModelRoute>>,
) -> io::Result<PresetRuntime> {
    let ptc = scope
        .ptc
        .map(|settings| {
            Ok::<_, io::Error>(dshr_agent_core::InteractivePtc {
                executable: crate::compatibility_host::desktop_installation()?,
                executor: settings.executor,
                runtime: settings.runtime,
                search: settings.search,
                subagent_bindings: settings.subagent_bindings,
            })
        })
        .transpose()?;
    Ok(PresetRuntime {
        default_preset,
        native_tools: scope.native_tools,
        goal_tools: scope.goal_tools,
        team: scope
            .team
            .map(|config| {
                Ok::<_, io::Error>(dshr_agent_core::InteractiveTeam {
                    executable: crate::compatibility_host::desktop_installation()?,
                    config,
                })
            })
            .transpose()?,
        plan_section,
        todo_parallel: scope.todo_parallel,
        present_max_files: scope.present_max_files,
        workspace_changes: workspace_changes.and_then(|config| {
            Some(dshr_agent_core::DesktopWorkspaceChanges {
                executable: crate::compatibility_host::desktop_installation().ok()?,
                home: home.join("official-desktop"),
                archive_root: home.join("workspace-changes"),
                config,
            })
        }),
        skills: scope
            .skills
            .map(|config| -> io::Result<_> {
                Ok(dshr_agent_core::DesktopSkills {
                    executable: crate::compatibility_host::desktop_installation()?,
                    home: home.join("official-desktop"),
                    config,
                })
            })
            .transpose()?,
        workspace_dependencies: scope
            .workspace_dependencies
            .then(|| -> io::Result<_> {
                Ok(dshr_agent_core::DesktopWorkspaceDependencies {
                    executable: crate::compatibility_host::desktop_installation()?,
                    home: home.join("official-desktop"),
                })
            })
            .transpose()?,
        office: scope
            .office
            .map(|settings| -> io::Result<_> {
                Ok(dshr_agent_core::DesktopOffice::new(
                    crate::compatibility_host::desktop_installation()?,
                    home.to_owned(),
                    settings,
                ))
            })
            .transpose()?,
        questions: scope
            .questions
            .map(|config| -> io::Result<_> {
                Ok(dshr_agent_core::InteractiveQuestions {
                    executable: crate::compatibility_host::desktop_installation()?,
                    config,
                })
            })
            .transpose()?,
        web: scope
            .web
            .filter(|config| config.grants().next().is_some())
            .map(|config| -> io::Result<_> {
                Ok(dshr_agent_core::InteractiveWeb {
                    executable: crate::compatibility_host::desktop_installation()?,
                    config,
                })
            })
            .transpose()?,
        shell: scope
            .shell
            .map(|config| -> io::Result<_> {
                Ok(dshr_agent_core::InteractiveShell {
                    executable: crate::compatibility_host::desktop_installation()?,
                    home: home.join("official-desktop"),
                    config,
                })
            })
            .transpose()?,
        tools: scope.tools,
        policy,
        ptc,
    })
}

#[cfg(test)]
pub(super) fn load(
    home: &Path,
    preset: Option<&str>,
) -> io::Result<(InteractiveSubagentTools, Option<Vec<ChildModelRoute>>)> {
    let Some(mut snapshot) = load_snapshot(home)? else {
        return Ok((InteractiveSubagentTools::default(), None));
    };
    let tools = match preset {
        None => snapshot.tools,
        Some(id) => snapshot
            .presets
            .remove(id)
            .map_or_else(InteractiveSubagentTools::default, |row| row.tools),
    };
    Ok((tools, snapshot.allowed_models))
}

pub(super) fn preset_label(id: &str) -> String {
    match id {
        "standard" => "标准模式",
        "chat" => "聊天模式",
        "ptc" => "PTC 模式",
        "minimal" => "极简模式",
        "cordis" => "创造模式",
        _ => id,
    }
    .into()
}

#[cfg(test)]
fn load_snapshot(home: &Path) -> io::Result<Option<Snapshot>> {
    let Some(data) = read_optional(&home.join(FILE))? else {
        return Ok(None);
    };
    let snapshot: Snapshot = serde_json::from_slice(&data)?;
    let profile = home.join("official-desktop/profiles/desktop");
    let stamp = [
        profile.join("package.json"),
        profile.join("cordis.patch.yml"),
    ];
    for (path, expected) in stamp.iter().zip(&snapshot.profile) {
        let actual = read_optional(path)?.map(|data| format!("{:x}", Sha256::digest(data)));
        if &actual != expected {
            return Ok(None);
        }
    }
    if snapshot.version != 1
        || std::iter::once(&snapshot.tools)
            .chain(snapshot.presets.values().map(|preset| &preset.tools))
            .any(|tools| {
                !(1..(1u64 << 53)).contains(&(tools.max_active as u64))
                    || [tools.spawn_depth, tools.fork_depth]
                        .into_iter()
                        .flatten()
                        .any(|depth| depth > 1)
            })
    {
        return Err(io::Error::other("无法读取当前官方子代理工具配置"));
    }
    Ok(Some(snapshot))
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
