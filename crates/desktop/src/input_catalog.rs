//! Read-only discovery for the composer and transcript. The selected preset
//! never grants a model tool or changes the session's filesystem permissions.
use crate::compatibility_host::desktop_installation;
use dshr_agent_core::DesktopSkills;
use dshr_plugin_host::DesktopRegistrations;
use serde_json::{Value, json};
use std::{io, path::Path};

const REGISTRY: &str = "@deepseek-ai/dsh-skill";
const FILES: &str = "@deepseek-ai/dsh-skill-filesystem";
const OFFICE: &str = "@deepseek-ai/dsh-skill-office";
const BADGE: &str = "@deepseek-ai/dsh-skill-badge";
const SANDBOX: &str = "@deepseek-ai/dsh-sandbox-local";
const PROVIDERS: &[&str] = &[REGISTRY, FILES, OFFICE, BADGE, SANDBOX];

pub(crate) struct Commands {
    pub(crate) list: Value,
    pub(crate) compact: Option<Value>,
}

impl Commands {
    pub(crate) fn has(&self, name: &str) -> bool {
        self.list
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["name"] == name))
    }

    pub(crate) fn local(
        home: &Path,
        preset: Option<&str>,
        locked: bool,
    ) -> io::Result<Option<Self>> {
        if !crate::stock_turn::eligible(home, preset) {
            return Ok(None);
        }
        Ok(Some(Self {
            list: crate::stock_turn::commands(preset, locked)?,
            compact: crate::delegation_preferences::compact_policy(home, preset, locked)?,
        }))
    }

    pub(crate) async fn project(
        home: &Path,
        preset: Option<&str>,
        locked: bool,
    ) -> io::Result<Self> {
        const COMMANDS: &str = "@deepseek-ai/dsh-commands";
        const GOAL: &str = "@deepseek-ai/dsh-goal";
        const PLAN: &str = "@deepseek-ai/dsh-plan-mode";
        const BASIC: &str = "@deepseek-ai/dsh-compaction-basic";
        const PRUNER: &str = "@deepseek-ai/dsh-compaction-tool-result-pruner";
        const IMAGES: &str = "@deepseek-ai/dsh-compaction-image-offload";
        const GLOBAL: &[&str] = &[
            COMMANDS,
            "@deepseek-ai/dsh-permission-presets",
            "@deepseek-ai/dsh-session-log-export",
            "@deepseek-ai/dsh-command-feedback",
        ];
        let packages = [
            GLOBAL,
            &[
                GOAL,
                PLAN,
                BASIC,
                PRUNER,
                IMAGES,
                "@deepseek-ai/dsh-command-goal",
                "@deepseek-ai/dsh-command-compact",
            ],
        ]
        .concat();
        let lease = DesktopRegistrations::open(
            dshr_agent_core::plugin_runtime(),
            &desktop_installation()?,
            home,
        )
        .await?;
        let rows = lease
            .project_scoped(
                preset,
                locked,
                &packages,
                GLOBAL,
                &["planMode", "compaction", "toolResultPruner"],
            )
            .await?;
        let enabled = |key: &str| rows.get(key).is_some();
        // Only reuse the locked client labels and input hints. Admission
        // depends on the live registrations and their backing services.
        let mut list: Vec<Value> =
            serde_json::from_str(include_str!("../compat/stock-commands.json"))?;
        list.retain(|row| {
            enabled(COMMANDS)
                && row["definitionId"].as_str().is_some_and(enabled)
                && match row["name"].as_str() {
                    Some("goal") => enabled(GOAL),
                    Some("plan") => rows[PLAN]["section"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty()),
                    Some("compact") => enabled(BASIC),
                    Some("permission" | "export" | "feedback") => true,
                    _ => false,
                }
        });
        let mut result = Self {
            list: Value::Array(list),
            compact: None,
        };
        if result.has("compact") {
            let config = |key: &str| {
                if rows[key] == json!({}) {
                    Value::Null
                } else {
                    rows[key].clone()
                }
            };
            let mut policy = json!({"config":config(BASIC),"imageOffload":enabled(IMAGES)});
            if enabled(PRUNER) {
                policy["toolPruner"] = config(PRUNER);
            }
            if !literal(&policy) {
                return Err(io::Error::other("压缩策略包含未授权的动态配置。"));
            }
            result.compact = Some(policy);
        }
        Ok(result)
    }
}

// Recognize the two bundled path selectors as data. Never evaluate profile
// JavaScript or accept a client-supplied directory as a packaged skill root.
const PACKAGED: &str = "process.getBuiltinModule('node:path').join(process.getBuiltinModule('node:path').dirname(process.getBuiltinModule('node:module').createRequire(baseUrl).resolve('@deepseek-ai/dsh-agent-preset/package.json')), 'skills')";
const PYTHON: &str = "ctx.get('profileContext')?.name === 'desktop' && process.env.DSH_PRIMARY_RUNTIME ? 'workspace-dependencies' : 'user'";

pub(crate) fn literal(value: &Value) -> bool {
    match value {
        Value::Array(rows) => rows.iter().all(literal),
        Value::Object(row) => !row.contains_key("__jsExpr") && row.values().all(literal),
        _ => true,
    }
}

pub(crate) fn providers(mut rows: Value, bundled_runtime: bool) -> io::Result<Value> {
    if rows.get(REGISTRY).is_none() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut config = json!({"registry":rows[REGISTRY],"aclSkill":rows.get(SANDBOX).is_some()});
    if let Some(dirs) = rows
        .get_mut(FILES)
        .and_then(|row| row.get_mut("customSkillDirs"))
        .and_then(Value::as_array_mut)
    {
        let before = dirs.len();
        dirs.retain(|path| path != &json!({"__jsExpr":PACKAGED}));
        config["packagedPreset"] = json!(before != dirs.len());
    }
    if rows[OFFICE]["pythonEnvironment"] == json!({"__jsExpr":PYTHON}) {
        rows[OFFICE]["pythonEnvironment"] = json!(if bundled_runtime {
            "workspace-dependencies"
        } else {
            "user"
        });
    }
    for (key, package) in [("filesystem", FILES), ("office", OFFICE), ("badge", BADGE)] {
        if let Some(value) = rows.get_mut(package) {
            config[key] = value.take();
        }
    }
    if !literal(&config) {
        return Err(io::Error::other("技能目录包含未授权的动态配置。"));
    }
    Ok(config)
}

pub(crate) async fn skills(
    home: &Path,
    preset: Option<&str>,
    locked: bool,
    workspace: &Path,
    current: Option<&Path>,
    session: &str,
) -> io::Result<Value> {
    let executable = desktop_installation()?;
    let lease =
        DesktopRegistrations::open(dshr_agent_core::plugin_runtime(), &executable, home).await?;
    let rows = lease.project(preset, locked, PROVIDERS).await?;
    let runtime = executable
        .with_file_name("resources")
        .join("runtime/primary-runtime");
    let service = DesktopSkills {
        config: providers(rows.clone(), runtime.is_dir())?,
        executable,
        home: home.join("official-desktop"),
    };
    let root = workspace.canonicalize()?;
    let cwd = current
        .filter(|path| {
            path.is_absolute()
                && path.is_dir()
                && path.canonicalize().is_ok_and(|dir| dir.starts_with(&root))
        })
        .unwrap_or(workspace);
    let result = service.list_for_input(session, cwd).await?;
    if rows != lease.project(preset, locked, PROVIDERS).await? {
        return Err(io::Error::other("技能目录配置已更改。"));
    }
    Ok(result)
}

#[test]
#[ignore = "requires the locked Windows desktop"]
fn installed_live_preset_catalog() -> io::Result<()> {
    use std::fs;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    let profile = home.join("official-desktop/profiles/desktop");
    let dir = workspace.join(".agents/skills/visible-here");
    fs::create_dir_all(&profile)?;
    fs::create_dir_all(&dir)?;
    fs::create_dir(workspace.join(".git"))?;
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: visible-here\ndescription: Scoped directory test.\n---\nText.\n",
    )?;
    let patch = profile.join("cordis.patch.yml");
    let write = |disabled: bool| {
        fs::write(
            &patch,
            format!(
                r#"
- id: agent-preset-registry
  config:
    default: custom
- insert:
    - id: preset-custom
      name: '@deepseek-ai/dsh-agent-preset'
      config:
        id: custom
        plugins:
          - id: scoped-files
            name: '@deepseek-ai/dsh-skill-filesystem'
            disabled: {disabled}
"#
            ),
        )
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _lease = runtime.block_on(DesktopRegistrations::open(
        dshr_agent_core::plugin_runtime(),
        &desktop_installation()?,
        &home,
    ))?;
    let visible = |preset: Option<&str>, locked| -> io::Result<bool> {
        let rows = runtime.block_on(skills(&home, preset, locked, &workspace, None, "blank"))?;
        Ok(rows
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "visible-here"))
    };
    write(false)?;
    let custom = runtime.block_on(Commands::project(&home, None, false))?;
    assert!(!custom.has("plan") && !custom.has("goal") && custom.compact.is_none());
    let standard = runtime.block_on(Commands::project(&home, Some("standard"), true))?;
    assert!(standard.has("plan") && standard.has("goal") && standard.compact.is_some());
    assert!(visible(None, false)?);
    assert!(!visible(None, true)?);
    assert!(visible(Some("custom"), true)?);
    assert!(!visible(Some("minimal"), true)?);
    write(true)?;
    assert!(!visible(Some("custom"), true)?);
    assert!(visible(Some("standard"), true)?);
    assert!(visible(Some("missing"), true).is_err());
    assert!(!home.join("desktop-subagents.json").exists());
    assert!(!home.join("sessions").exists());
    Ok(())
}

#[test]
fn only_bundled_selectors_are_resolved() {
    let mut rows = json!({(REGISTRY):{}, (FILES):{"customSkillDirs":[{"__jsExpr":PACKAGED},"custom"]},
        (OFFICE):{"pythonEnvironment":{"__jsExpr":PYTHON}}});
    let config = providers(rows.clone(), true).unwrap();
    assert_eq!(config["filesystem"]["customSkillDirs"], json!(["custom"]));
    assert_eq!(config["packagedPreset"], true);
    assert_eq!(
        config["office"]["pythonEnvironment"],
        "workspace-dependencies"
    );
    assert_eq!(config["aclSkill"], false);
    rows[FILES]["customSkillDirs"][0]["__jsExpr"] = json!("process.cwd()");
    assert!(providers(rows, true).is_err());
}
