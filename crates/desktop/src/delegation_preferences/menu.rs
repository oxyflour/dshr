use super::*;

// Only declarative metadata crosses this boundary. The locked profile patches
// are parsed once. Editable layers are composed again for each menu refresh.
pub(crate) fn declarations() -> io::Result<Vec<Value>> {
    use std::sync::OnceLock;
    static ENTRIES: OnceLock<Vec<Value>> = OnceLock::new();
    if let Some(entries) = ENTRIES.get() {
        return Ok(entries.clone());
    }
    let executable = crate::compatibility_host::desktop_installation()?;
    let mut archive = crate::react_archive::Archive::open(
        &executable.with_file_name("resources").join("app.asar"),
    )?;
    let mut patches = Vec::new();
    for bundle in ["base", "web-app"] {
        let root = format!("dsh/node_modules/@deepseek-ai/dsh-{bundle}");
        let manifest: Value =
            serde_json::from_slice(&archive.read(&format!("{root}/package.json"), "")?)?;
        let files = &manifest["dsh"]["bundle"]["patch"];
        for file in files
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(files))
        {
            let relative = file
                .as_str()
                .and_then(|s| s.strip_prefix("./"))
                .ok_or(io::ErrorKind::InvalidData)?;
            let path = format!("{root}/{relative}");
            patches.push((path.clone(), archive.verified(&path, "")?));
        }
    }
    let entries = dshr_plugin_host::profile::ProfilePlan::bundle_entries(
        patches
            .iter()
            .map(|(path, data)| (Path::new(path), data.as_str())),
    )?;
    Ok(ENTRIES.get_or_init(|| entries).clone())
}

fn enabled(row: &Value) -> bool {
    matches!(row["disabled"], Value::Null | Value::Bool(false))
}

fn has_plan(rows: &[Value]) -> bool {
    rows.iter().filter(|row| enabled(row)).any(|row| {
        if row["group"] == true {
            return row["config"]
                .as_array()
                .is_some_and(|children| has_plan(children));
        }
        row["name"] == "@deepseek-ai/dsh-plan-mode"
            && row["config"]["section"]
                .as_str()
                .is_some_and(|section| !section.trim().is_empty())
    })
}

pub(crate) fn menu(home: &Path) -> io::Result<PresetMenu> {
    compose_menu(home, None)
}

// The settings Client needs the unfiltered roster to reconcile a default
// when coding tools are switched off. Never forward profile config or secrets.
pub(crate) fn settings_roster(home: &Path) -> io::Result<Vec<Value>> {
    let mut rows = Vec::new();
    let menu = compose_menu(home, Some(&mut rows))?;
    rows.sort_by_key(|row| row["order"].as_i64().unwrap_or(0));
    for row in &mut rows {
        row["isDefault"] = Value::Bool(row["id"].as_str() == menu.default_preset.as_deref());
    }
    Ok(rows)
}

fn compose_menu(home: &Path, mut roster: Option<&mut Vec<Value>>) -> io::Result<PresetMenu> {
    use dshr_plugin_host::profile::ProfilePlan;
    let entries = match declarations() {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return builtin_menu(home),
        Err(error) => return Err(error),
    };
    let plan = ProfilePlan::desktop_builtins(&home.join("official-desktop"), entries)?;
    let service = |id: &str, package: &str| {
        let name = format!("@deepseek-ai/dsh-{package}");
        plan.entries
            .iter()
            .rev()
            .find(|row| row["id"] == id)
            .filter(|row| enabled(row) && row["name"] == name)
    };
    let commands = service("commands", "commands").is_some();
    let feedback = service("command-feedback", "command-feedback").is_some();
    let team = service("agent-team", "agent-team")
        .filter(|_| service("tool-agent-team", "tool-agent-team").is_some())
        .map(|row| row["config"]["defaultEnabled"] == true);
    let coding = service("ui-settings", "client-ui-settings")
        .is_some_and(|row| row["config"]["enabled"] != false);
    let mut menu = PresetMenu {
        coding_tools: coding,
        base_team: team,
        base_plan: commands && has_plan(&plan.entries),
        workspace_open: Some(service("open-in-app", "host-open-in-app").is_some()),
        session_export: Some(
            commands && service("session-log-download", "session-log-export").is_some(),
        ),
        session_feedback: Some(
            feedback && service("message-feedback", "message-feedback").is_some(),
        ),
        feedback_command: Some(commands && feedback),
        #[cfg(test)]
        ready: crate::stock_turn::eligible(home, None),
        ..Default::default()
    };
    let Some(registry) = service("agent-preset-registry", "agent-preset-registry") else {
        return Ok(menu);
    };
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    for row in &plan.entries {
        if !enabled(row) || row["name"] != "@deepseek-ai/dsh-agent-preset" {
            continue;
        }
        let config = &row["config"];
        let Some(id) = config["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if !ids.insert(id) {
            return Err(io::Error::other("会话模式 ID 重复"));
        }
        let name = config["name"].as_str();
        if let Some(rows) = roster.as_mut() {
            let mut item = serde_json::json!({"id": id, "order": config["order"].as_i64().unwrap_or(0)});
            for key in ["name", "description"] {
                if let Some(text) = config[key].as_str() {
                    item[key] = Value::String(text.to_owned());
                }
            }
            rows.push(item);
        }
        if let Some(team) = team {
            menu.preset_teams.insert(id.into(), team);
        }
        if menu.base_plan
            || commands
                && config["plugins"]
                    .as_array()
                    .is_some_and(|plugins| has_plan(plugins))
        {
            menu.plans.insert(id.into());
        }
        if !coding && name.is_none() && matches!(id, "minimal" | "ptc") {
            continue;
        }
        let label = name.map(str::to_owned).unwrap_or_else(|| preset_label(id));
        rows.push((
            config["order"].as_i64().unwrap_or(0),
            (id.to_owned(), label),
        ));
    }
    rows.sort_by_key(|(order, _)| *order);
    menu.options = rows.into_iter().map(|(_, option)| option).collect();
    let preferred = preferred_preset(&registry["config"])?;
    menu.default_preset = ids.contains(preferred).then(|| preferred.to_owned());
    Ok(menu)
}

#[test]
#[ignore = "requires the locked Desktop archive"]
fn installed_preset_declarations_ignore_legacy_grants() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    fs::write(home.join(FILE), b"stale host file")?;
    let initial = menu(home)?;
    let exe = crate::compatibility_host::desktop_installation()?;
    let mut archive = crate::react_archive::Archive::open(&exe.with_file_name("resources/app.asar"))?;
    let manifest: Value = serde_json::from_slice(&archive.read("package.json", "")?)?;
    let current = manifest["version"] == "0.3.0-rc.1";
    let mut expected = vec!["standard", "ptc", "minimal", "cordis"];
    if current {
        expected.insert(1, "chat");
    }
    assert_eq!(
        initial
            .options
            .iter()
            .map(|row| row.0.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(initial.default_preset.as_deref(), Some("standard"));
    assert!(initial.plans.contains("standard") && !initial.plans.contains("minimal"));
    let commands = crate::input_catalog::Commands::local(home, Some("standard"), true)?;
    if current {
        assert!(commands.is_none());
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        assert!(rt.block_on(crate::input_catalog::Commands::project(home, Some("standard"), true))?.has("compact"));
    } else {
        assert!(commands.unwrap().has("compact"));
    }
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    let patch = profile.join("cordis.patch.yml");
    fs::write(
        &patch,
        r#"
- id: agent-preset-registry
  config: {default: standard, selectedDefault: custom}
- id: ui-settings
  config: {enabled: false}
- id: agent-team
  config: {defaultEnabled: true}
- id: session-log-download
  disabled: true
- id: preset-cordis
  disabled: true
- insert:
    - id: custom-entry
      name: '@deepseek-ai/dsh-agent-preset'
      config: {id: custom, name: Custom, order: 5, plugins: []}
"#,
    )?;
    let edited = menu(home)?;
    assert_eq!(edited.default_preset.as_deref(), Some("custom"));
    let mut options = vec![("standard".into(), "标准模式".into()), ("custom".into(), "Custom".into())];
    if current {
        options.insert(1, ("chat".into(), "聊天模式".into()));
    }
    assert_eq!(edited.options, options);
    assert_eq!(edited.team_default(None, false), Some(true));
    assert!(!edited.coding_tools && !edited.plans.contains("custom"));
    assert_eq!(edited.session_export, Some(false));
    assert!(crate::input_catalog::Commands::local(home, Some("custom"), true)?.is_none());
    assert_eq!(fs::read(home.join(FILE))?, b"stale host file");
    assert!(!home.join("compat-runtime").exists());
    Ok(())
}
