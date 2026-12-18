use std::fs;

#[tokio::test]
#[ignore = "uses the locked Desktop profile and plugin manager"]
async fn installed_profile_inventory_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let registrations = dshr_plugin_host::DesktopRegistrations::open(
        dshr_agent_core::plugin_runtime(),
        &crate::compatibility_host::desktop_installation()?,
        root.path(),
    )
    .await?;
    let profile = root.path().join("official-desktop/profiles/desktop");
    let inventory = registrations.inventory().await?;
    assert!(!profile.join("package.json").exists());
    let report: Value = serde_json::from_str(include_str!(
        "../../../docs/progress/evidence/m1.1/windows-desktop-effective-plugins.json"
    ))?;
    let expected = &report["pluginGraph"];
    let plugins = inventory["plugins"].as_array().unwrap();
    assert_eq!(
        plugins.len() + 3,
        expected["host"].as_array().unwrap().len()
    );
    for row in expected["host"].as_array().unwrap() {
        let name = row["moduleName"].as_str().unwrap();
        if matches!(
            name,
            "cordis:include"
                | "@deepseek-ai/dsh-client-ui-directory-picker-native"
                | "@deepseek-ai/dsh-host-directory-picker-native"
        ) {
            assert!(!plugins.iter().any(|p| p["moduleName"] == name));
            continue;
        }
        let matches: Vec<_> = plugins
            .iter()
            .filter(|p| p["moduleName"] == name && p["patchId"] == row["patchId"])
            .collect();
        assert_eq!(matches.len(), 1, "{name}");
        let actual = matches[0];
        assert_eq!(actual["readOnlyReason"], row["readOnlyReason"], "{name}");
        // The Core profile always composes with telemetry disabled.
        assert_eq!(
            actual["enabled"],
            row["enabled"] == true && row["patchId"] != "session-telemetry-otel",
            "{name}"
        );
        assert!(actual["fiberPhase"].is_null());
    }
    let bundles = inventory["bundles"].as_array().unwrap();
    assert_eq!(bundles.len(), expected["bundles"].as_array().unwrap().len());
    for row in expected["bundles"].as_array().unwrap() {
        let actual = bundles.iter().find(|b| b["name"] == row["name"]).unwrap();
        for key in [
            "version",
            "official",
            "availability",
            "optional",
            "enabled",
            "listedByDefault",
        ] {
            assert_eq!(actual[key], row[key], "{} {key}", row["name"]);
        }
        assert_eq!(actual["installTarget"]["version"], row["installTarget"]);
        assert_eq!(actual["error"]["code"], row["error"]);
        let entries: Vec<_> = actual["rows"].as_array().unwrap().iter().map(|r| json!({
            "rowId":r["rowId"], "moduleName":r["moduleName"], "inProfile":r.get("entryId").is_some()
        })).collect();
        assert_eq!(row["rows"], json!(entries));
    }
    let patch = profile.join("cordis.patch.yml");
    let exe = crate::compatibility_host::desktop_installation()?;
    let load = || dshr_agent_core::DesktopProfileSnapshot::load(root.path(), &exe);
    let initial = load().await?;
    for bundle in [
        "@deepseek-ai/dsh-base",
        "@deepseek-ai/dsh-web-app",
        "file:unknown",
    ] {
        assert!(initial.set_bundle_enabled(bundle, false).await.is_err());
    }
    assert!(!profile.join("package.json").exists());
    let bundle = "@deepseek-ai/dsh-experimental-auto-review";
    assert!(
        initial
            .bundle_detail("file:unknown", "zh", None)
            .await
            .is_err()
    );
    for illegal in [
        "../package.json",
        "C:/other",
        "https://example.org/pic.svg",
        "%2e%2e/image",
    ] {
        assert!(
            initial
                .bundle_detail(bundle, "zh", Some(illegal))
                .await
                .is_err()
        );
    }
    let target = "include:command-feedback";
    let enabled = |snapshot: &dshr_agent_core::DesktopProfileSnapshot| {
        snapshot.inventory()["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["entryId"] == target)
            .unwrap()["enabled"]
            == true
    };
    assert!(enabled(&initial));
    for id in ["include:plugin-manager", "include:missing"] {
        assert!(initial.set_enabled(id, false).await.is_err());
    }
    assert_eq!(
        initial.set_enabled(target, true).await?["value"]["changed"],
        false
    );
    assert!(!patch.exists());
    let result = initial.set_enabled(target, false).await?;
    assert_eq!(result["value"]["application"], "restart-required");
    assert_eq!(result["value"]["changed"], true);
    assert!(initial.set_enabled(target, true).await.is_err());
    let disabled = load().await?;
    assert!(!enabled(&disabled));
    assert_eq!(
        disabled.set_enabled(target, true).await?["value"]["changed"],
        true
    );
    assert!(enabled(&load().await?));
    assert_eq!(fs::read_to_string(&patch)?.trim(), "[]");
    let external = "# preserve this\n- id: command-feedback\n  config: {}\n";
    fs::write(&patch, external)?;
    assert!(disabled.set_enabled(target, false).await.is_err());
    assert_eq!(fs::read_to_string(&patch)?, external);
    load().await?.set_enabled(target, false).await?;
    let saved = fs::read_to_string(&patch)?;
    assert!(saved.contains("# preserve this") && saved.contains("config: {}"));
    assert!(!enabled(&load().await?));
    let manifest = profile.join("package.json");
    let mut document = json!({"name":"local", "private":true, "dependencies":{}, "custom":{"key":1},
        "dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]}}});
    fs::write(&manifest, serde_json::to_vec(&document)?)?;
    let bundle = "@deepseek-ai/dsh-experimental-auto-review";
    let snapshot = load().await?;
    assert_eq!(
        snapshot.set_bundle_enabled(bundle, true).await?["value"]["changed"],
        true
    );
    assert!(snapshot.set_bundle_enabled(bundle, false).await.is_err());
    document["dsh"]["profile"]["bundles"]
        .as_array_mut()
        .unwrap()
        .push(json!(bundle));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&manifest)?)?,
        document
    );
    assert_eq!(fs::read_to_string(&patch)?, saved);
    fs::write(&patch, "- id: tool-goal\n  disabled: !!js 1 === 1\n")?;
    assert!(registrations.inventory().await.is_err());
    fs::write(&patch, "- id: plugin-manager\n  disabled: true\n")?;
    assert!(registrations.inventory().await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires the locked Windows Desktop install and loopback access"]
async fn installed_manager_cancels_only_the_requested_install() -> io::Result<()> {
    use std::time::Duration;
    let root = tempfile::tempdir()?;
    let home = root.path();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let manager = Manager::default();
    let call = |method: &str, input| manager.request(home, method.to_owned(), input);
    call("inventory", json!({})).await?;
    let install = call("installBundle", json!({"spec":"dshr-held-install@1.0.0",
        "options":{"enabled":false,"registry":url,"requestId":"active"}}));
    let control = async {
        let (_socket, _) = listener.accept().await?;
        let wrong = call("cancelInstall", json!({"id":"other"})).await?;
        assert_eq!(wrong["value"]["status"], "not-running");
        let (wait, stop) = tokio::join!(
            call("waitForInstall", json!({"id":"active"})),
            call("cancelInstall", json!({"id":"active"})),
        );
        assert_eq!(stop?["value"]["status"], "cancelled");
        wait
    };
    let (installed, waited) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(install, control)
    }).await.expect("manager control waited for the snapshot lock");
    let answer = installed?;
    assert_eq!(answer["value"]["application"], "cancelled");
    assert_eq!(answer, waited?);
    assert_eq!(call("waitForInstall", json!({"id":"active"})).await?["value"], Value::Null);
    assert!(!home.join("official-desktop/profiles/desktop/package.json").exists());
    Ok(())
}

#[tokio::test]
#[ignore = "terminates only the temporary profile's own Node executor"]
async fn installed_extension_recovers_after_executor_exit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    let patch = profile.join("cordis.patch.yml");
    let file = home.join("exit-probe.mjs");
    let marker = home.join("events.txt");
    let trigger = home.join("exit");
    let name = url::Url::from_file_path(&file).unwrap();
    fs::write(&patch, json!([{"insert":[{
        "id":"local-extension", "name":name.as_str()
    }]}]).to_string())?;
    let source = format!(r#"
        import {{ appendFileSync, existsSync }} from 'node:fs';
        export const inject = ['dynamicCordisRunner'];
        export function apply(ctx) {{
            const record = event => appendFileSync({}, event + ' ');
            record('open');
            const timer = setInterval(() => {{
                if (existsSync({})) process.exit(79);
            }}, 25);
            ctx.effect(() => () => {{ clearInterval(timer); record('close'); }});
        }}
    "#, json!(marker), json!(trigger));
    fs::write(&file, &source)?;
    let exe = crate::compatibility_host::desktop_installation()?;
    let services = Services::default();
    // Another consumer intentionally keeps the dead transport referenced.
    let _held = dshr_plugin_host::DesktopRegistrations::open(
        dshr_agent_core::plugin_runtime(), &exe, home,
    ).await?;
    let stale = services.acquire(home, &exe).await?;
    assert_eq!(stale.call("inventory", vec![]).await?["ok"], true);
    let (scheduler, updates) = crate::schedule_worker::Scheduler::start(home)?;
    let tasks = || crate::schedule_worker::tasks(&scheduler.channel, None);
    assert_eq!(tasks()?["ok"], true);
    fs::write(&trigger, "")?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while stale.call("inventory", vec![]).await.is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }).await.map_err(io::Error::other)?;
    fs::remove_file(trigger)?;
    // The live schedule channel must survive the failed generation.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match updates.recv().await.unwrap() {
                crate::schedule_worker::ScheduleEvent::Changed => break,
                crate::schedule_worker::ScheduleEvent::Closed(result) => panic!("{result:?}"),
                _ => {}
            }
        }
    }).await.map_err(io::Error::other)?;
    assert_eq!(tasks()?["ok"], true);
    let finished = scheduler.finished.clone();
    drop(scheduler);
    let _ = finished.recv().await;
    // A crash cannot silently grant changed code or redirect an old client.
    fs::write(&file, format!("{source}\n// changed"))?;
    assert!(services.acquire(home, &exe).await.is_err());
    assert_eq!(fs::read_to_string(&marker)?, "open ");
    fs::write(&file, source)?;
    let fresh = services.acquire(home, &exe).await?;
    assert!(!Arc::ptr_eq(&stale, &fresh));
    assert_eq!(fresh.call("inventory", vec![]).await?["ok"], true);
    assert_eq!(stale.call("inventory", vec![]).await.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    fs::write(&patch, "[]")?;
    let _disabled = services.acquire(home, &exe).await?;
    assert_eq!(fs::read_to_string(&marker)?, "open open close ");
    Ok(())
}

#[tokio::test]
#[ignore = "uses the locked Desktop runner on a warm executor"]
async fn installed_extension_reselection_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    let patch = profile.join("cordis.patch.yml");
    let file = home.join("extension.mjs");
    let name = url::Url::from_file_path(&file).unwrap();
    let marker = home.join("events.txt");
    let select = |enabled: bool| fs::write(&patch, json!([{"insert":[{
        "id":"local-extension","name":name.as_str(),"disabled":!enabled
    }]}]).to_string());
    let install = |version: &str| fs::write(&file, format!(r#"
        import {{ appendFileSync }} from 'node:fs';
        export const inject = ['dynamicCordisRunner'];
        export function apply(ctx) {{
            const record = event => appendFileSync({}, event + '{version} ');
            if (ctx.get('profileContext') || ctx.get('tools') || !ctx.get('dynamicCordisRunner')) {{
                throw Error('Unexpected extension inputs');
            }}
            // Private children of two independent extensions may use the same key.
            ctx.provide('privateChild', {{}});
            record('open');
            ctx.effect(() => () => record('close'));
        }}
    "#, json!(marker)));
    let exe = crate::compatibility_host::desktop_installation()?;
    // Hold a second consumer so Node's module cache survives all releases.
    let _consumer = dshr_plugin_host::DesktopRegistrations::open(
        dshr_agent_core::plugin_runtime(), &exe, home,
    ).await?;
    let services = Services::default();
    install("1")?;
    select(true)?;
    let first = services.acquire(home, &exe).await?;
    let second_view = Services::default();
    assert!(Arc::ptr_eq(&first, &second_view.acquire(home, &exe).await?));
    assert_eq!(fs::read_to_string(&marker)?, "open1 ");
    install("2")?;
    assert!(first.call("inventory", vec![]).await.is_err());
    assert!(services.acquire(home, &exe).await?.call("inventory", vec![]).await.is_err());
    select(false)?;
    let disabled = second_view.acquire(home, &exe).await?;
    assert_eq!(fs::read_to_string(&marker)?, "open1 close1 ");
    assert_eq!(first.call("inventory", vec![]).await.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    select(true)?;
    let next = services.acquire(home, &exe).await?;
    assert!(disabled.call("inventory", vec![]).await.is_err());
    assert_eq!(next.call("inventory", vec![]).await?["ok"], true);
    select(false)?;
    services.acquire(home, &exe).await?;
    assert_eq!(fs::read_to_string(&marker)?, "open1 close1 open2 close2 ");
    let peer = home.join("peer.mjs");
    fs::copy(&file, &peer)?;
    fs::write(&patch, json!([{"insert":[
        {"id":"local-extension","name":name.as_str()},
        {"id":"peer","name":url::Url::from_file_path(&peer).unwrap().as_str()}
    ]}]).to_string())?;
    let both = services.acquire(home, &exe).await?;
    assert_eq!(both.call("inventory", vec![]).await?["ok"], true);
    select(false)?;
    services.acquire(home, &exe).await?;
    assert_eq!(fs::read_to_string(marker)?, "open1 close1 open2 close2 open2 open2 close2 close2 ");
    Ok(())
}

#[tokio::test]
#[ignore = "uses the locked Desktop settings schemas"]
async fn installed_settings_projection_without_host() -> io::Result<()> {
    use dshr_agent_core::DesktopSettings;
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    let patch = profile.join("cordis.patch.yml");
    let exe = crate::compatibility_host::desktop_installation()?;
    let load = || DesktopSettings::load(home, &exe);
    let first = load().await?;
    assert!(!patch.exists() && !profile.join("package.json").exists());
    let section = |settings: &DesktopSettings, ns: &str| settings.namespaces().iter()
        .find(|row| row["ns"] == ns).unwrap_or_else(|| panic!("missing {ns}")).clone();
    if first.enabled().contains(&"@deepseek-ai/dsh-client-ui-sidebar-documentpreview") {
        assert!(section(&first, "ui-sidebar-documentpreview")["value"]["newFilePreview"].is_boolean());
        assert!(section(&first, "action-cards")["value"]["enabled"].is_boolean());
    }
    assert!(first.namespaces().iter().all(|row| row["schema"]["refs"].is_object()));
    let theme = section(&first, "ui-theme");
    let rev = theme["revision"].as_u64().unwrap();
    assert_eq!(theme["value"]["fontSize"], 14);
    assert!(first.set("ui-theme", rev + 1, json!({"fontSize":18})).await.is_err());
    assert!(first.set("settings", rev, json!({"enabled":true})).await.is_err());
    for change in [json!({"fontSize":200}), json!({"defaultPreset":"read-only"}),
                   json!({"fontSize":{"__jsExpr":"10"}})] {
        assert_eq!(first.set("ui-theme", rev, change).await?["ok"], false);
    }
    assert!(!patch.exists());
    let changed = first.set("ui-theme", rev, json!({"fontSize":18,"preference":"dark"})).await?;
    assert_eq!(changed["ok"], true);
    assert!(changed.get("patch").is_none());
    assert!(first.set("ui-theme", rev, json!({"fontSize":12})).await.is_err());
    let current = load().await?;
    let theme = section(&current, "ui-theme");
    assert_eq!(theme["base"]["fontSize"], 14);
    assert_eq!(theme["user"]["fontSize"], 18);
    assert_eq!(crate::ui_preferences::UiPreferences::load(home)?.conversation_font_size, 18);
    let search = section(&current, "web-search-deepseek");
    let key = "synthetic-rt03-write-only-value";
    let saved = current.set("web-search-deepseek", search["revision"].as_u64().unwrap(),
        json!({"apiKey":key})).await?;
    assert_eq!(saved["ok"], true);
    assert!(!saved.to_string().contains(key));
    let after = load().await?;
    assert!(!json!(after.namespaces()).to_string().contains(key));
    assert!(section(&after, "web-search-deepseek")["secrets"].as_array().unwrap()
        .iter().any(|s| s["path"] == json!(["apiKey"]) && s["set"] == true));
    let original = fs::read_to_string(&patch)?;
    assert!(original.contains(key));
    fs::write(&patch, format!("{original}\n# concurrent edit\n"))?;
    let chat = section(&after, "ui-chat");
    let result = after.set("ui-chat", chat["revision"].as_u64().unwrap(), json!({"performanceUsage":"compact"})).await;
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert!(fs::read_to_string(&patch)?.contains("# concurrent edit"));
    Ok(())
}

#[tokio::test]
#[ignore = "uses locked profile grants and original plugin configuration schemas"]
async fn installed_manager_cards_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let manager = Manager::default();
    let call = |method: &str, input| manager.request(home, method.to_string(), input);
    let read = || call("inventory", json!({}));
    let first = read().await?;
    let forms = &first["forms"];
    let sections = forms["value"]["namespaces"].as_array().expect("card schemas");
    for ns in ["subagent", "web", "web-search-deepseek"] {
        assert!(sections.iter().any(|row| row["ns"] == ns), "{ns}");
    }
    assert!(!sections.iter().any(|row| row["ns"] == "ui-theme"));
    assert!(sections.iter().any(|row| row["ns"] == "pwsh-sandbox" || row["ns"] == "bash-sandbox"));
    let agent = sections.iter().find(|row| row["ns"] == "agent-loop").unwrap();
    let edit = |ns: &str| call("mutate", json!({"ns":ns,"expectedRevision":agent["revision"],
        "ops":[{"op":"set","path":["maxParallelToolCalls"],"value":3}]}));
    assert_eq!(edit("ui-settings").await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(edit("agent-loop").await?["value"]["value"]["maxParallelToolCalls"], 3);
    assert_eq!(edit("agent-loop").await.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    call("setPluginEnabled", json!({"id":"include:command-feedback","enabled":false})).await?;
    let file = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
    let patch = fs::read_to_string(&file)?;
    assert!(patch.contains("maxParallelToolCalls"));
    let active = read().await?;
    assert!(!manager.profile_changed());
    let revision = active["forms"]["value"]["namespaces"].as_array().unwrap().iter()
        .find(|row| row["ns"] == "agent-loop").unwrap()["revision"].clone();
    fs::write(&file, "- id: ui-settings-agent-loop\n  disabled: true\n")?;
    assert!(manager.profile_changed());
    assert!(!manager.profile_changed());
    let denied = call("mutate", json!({"ns":"agent-loop","expectedRevision":revision,
        "ops":[{"op":"set","path":["maxParallelToolCalls"],"value":5}]})).await;
    assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(fs::read_to_string(&file)?, "- id: ui-settings-agent-loop\n  disabled: true\n");
    let disabled = read().await?;
    assert!(disabled["forms"]["value"]["namespaces"].as_array().unwrap().iter().all(|row| row["ns"] != "agent-loop"));
    assert_eq!(edit("agent-loop").await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    fs::write(&file, "invalid: [")?;
    let fresh = Manager::default();
    assert!(fresh.request(home, "inventory".into(), json!({})).await.is_err());
    assert!(!fresh.profile_changed());
    fs::write(&file, patch)?;
    assert!(fresh.profile_changed());
    assert_eq!(fresh.request(home, "inventory".into(), json!({})).await?["ok"], true);
    Ok(())
}

#[tokio::test]
#[ignore = "uses the 0.3 Desktop preset roster and settings schema"]
async fn installed_settings_agent_presets_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let panel = Settings::default();
    let call = |method: &str, input| panel.request(home, method.to_string(), input);
    assert!(call("agentPresets", json!({})).await.is_err());
    let initial = call("describe", json!({})).await?;
    let section = initial["value"]["namespaces"].as_array().unwrap().iter()
        .find(|row| row["ns"] == "agent-preset-registry").unwrap();
    let rows = call("agentPresets", json!({})).await?;
    assert!(rows["value"]["presets"].as_array().unwrap().iter()
        .any(|row| row["id"] == "standard" && row["isDefault"] == true && row.get("name").is_none()));
    assert!(call("readPreset", json!({"id":"../ptc"})).await.is_err());
    assert!(call("readPreset", json!({"id":"ptc"})).await?["value"]["content"]
        .as_str().unwrap().contains("preset-ptc"));
    let change = |id: &str| call("mutate", json!({"ns":"agent-preset-registry",
        "ops":[{"op":"set","path":["selectedDefault"],"value":id}],"expectedRevision":section["revision"]}));
    assert!(change("missing").await.is_err());
    let saved = change("ptc").await?;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(crate::delegation_preferences::menu(home)?.default_preset.as_deref(), Some("ptc"));
    let reopened = Settings::default();
    reopened.request(home, "describe".into(), json!({})).await?;
    let after = reopened.request(home, "agentPresets".into(), json!({})).await?;
    assert!(after["value"]["presets"].as_array().unwrap().iter()
        .any(|row| row["id"] == "ptc" && row["isDefault"] == true));
    fs::write(home.join("official-desktop/profiles/desktop/cordis.patch.yml"),
        "- id: ui-agent-preset\n  disabled: true\n")?;
    call("describe", json!({})).await?;
    assert!(call("agentPresets", json!({})).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "uses the locked Desktop settings Clients and inventory gateway"]
async fn installed_settings_contributions_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    let panel = Settings::default();
    let request = |method: &str| panel.request(home, method.to_string(), json!({}));
    assert!(request("pluginInventory").await.is_err());
    let first = request("describe").await?;
    let lease = dshr_plugin_host::DesktopRegistrations::open(
        dshr_agent_core::plugin_runtime(), &crate::compatibility_host::desktop_installation()?, home,
    ).await?;
    let initial = first["enabled"].as_array().unwrap();
    for name in ["ui-theme", "locale", "ui-chat", "ui-conversation", "ui-settings-session-log"] {
        assert!(initial.contains(&json!(format!("@deepseek-ai/dsh-client-{name}"))), "{name}");
    }
    assert_eq!(request("pluginInventory").await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    let data = json!({"value":lease.plugin_inventory().await?});
    let presets = data["value"]["agentPresets"].as_array().unwrap();
    assert_eq!(presets.iter().filter(|preset| preset["isDefault"] == true).count(), 1);
    let standard = presets.iter().find(|preset| preset["id"] == "standard").unwrap();
    let members = standard["rows"].as_array().unwrap();
    assert!(!members.is_empty());
    assert!(members.iter().all(|row| row.get("config").is_none() && row["fiberPhase"].is_null()));
    let rows = data["value"]["entries"].as_array().unwrap();
    assert!(rows.iter().any(|row| row["moduleName"] == "@deepseek-ai/dsh-client-ui-settings-general"));
    assert!(rows.iter().all(|row| row.get("config").is_none()));
    assert!(!profile.join("package.json").exists());
    fs::create_dir_all(&profile)?;
    fs::write(profile.join("cordis.patch.yml"), "- id: plugin-inventory\n  disabled: true\n- id: ui-settings-session-log\n  disabled: true\n")?;
    assert_eq!(request("pluginInventory").await.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    let next = request("describe").await?;
    let remaining = next["enabled"].as_array().unwrap();
    assert_eq!(remaining.len() + 2, initial.len());
    assert!(!remaining.contains(&json!("@deepseek-ai/dsh-client-ui-settings-session-log")));
    assert_eq!(request("pluginInventory").await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    Ok(())
}

#[tokio::test]
#[ignore = "uses the locked Desktop account service against a temporary loopback platform"]
async fn installed_account_flow_without_host() -> io::Result<()> {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let patch = profile.join("cordis.patch.yml");
    fs::write(&patch, json!([{"id":"deepseek-account","config":{
        "platformOrigin":origin,"harnessOrigin":origin,"inferenceOrigin":origin,"allowLoopbackHttp":true
    }}]).to_string())?;
    let (redirect, mut redirects) = tokio::sync::mpsc::channel(2);
    let token = "synthetic-platform-test-only";
    let platform = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await?;
            let mut input = BufReader::new(socket);
            let mut line = String::new();
            input.read_line(&mut line).await?;
            let mut length = 0;
            let mut grant = false;
            loop {
                let mut header = String::new();
                if input.read_line(&mut header).await? == 0 || header == "\r\n" { break; }
                if let Some((key, value)) = header.split_once(':') {
                    if key.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); }
                    if key.eq_ignore_ascii_case("x-dsh-auth-token") { grant = value.trim() == token; }
                }
            }
            let mut bytes = vec![0; length];
            input.read_exact(&mut bytes).await?;
            let payload = if line.contains("/auth_init ") {
                let args: Value = serde_json::from_slice(&bytes)?;
                assert_eq!(args["login_source"], "desktop");
                redirect.send(args).await.unwrap();
                json!({"authorize_id":"local","authorize_url":format!("{origin}/dsh/authorize"),"expires_in":30})
            } else if line.contains("/auth_exchange ") {
                let args: Value = serde_json::from_slice(&bytes)?;
                assert_eq!(args["code"], "test");
                json!({"token":token,"authorized_url":format!("{origin}/dsh/authorized")})
            } else {
                assert!(line.contains("/auth_cancel ") || grant, "unexpected platform request");
                json!({})
            };
            let body = json!({"code":0,"data":{"biz_code":0,"biz_data":payload}}).to_string();
            input.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await?;
            if grant { return Ok::<_,io::Error>(()); }
        }
    });
    let panel = Settings::default();
    let request = |args| panel.request(home, "account".into(), args);
    let watch = || request(json!({"operation":"watch"}));
    let client = json!({"locale":"zh","timezoneOffsetSeconds":28800});
    let start = || request(json!({"operation":"startSignIn","client":client}));
    let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5)).build().map_err(io::Error::other)?;
    tokio::time::timeout(Duration::from_secs(25), async {
        assert!(watch().await.is_err());
        panel.request(home, "describe".into(), json!({})).await?;
        assert_eq!(watch().await?["value"]["state"]["status"], "signed-out");
        for cancel in [true,false] {
            assert_eq!(start().await?["ok"], true);
            let attempt = loop {
                let frame = watch().await?;
                let attempt = &frame["value"]["state"]["attempt"];
                if attempt["phase"] == "waiting-browser" { break attempt.clone(); }
                assert_ne!(attempt["phase"], "failed", "{frame}");
            };
            let args = redirects.recv().await.unwrap();
            let callback = args["redirect_uri"].as_str().unwrap();
            assert!(callback.starts_with("http://127.0.0.1:") && callback.ends_with("/oauth/callback"));
            assert_eq!(http.get(format!("{callback}?code=test&state=wrong")).send().await.map_err(io::Error::other)?.status(),400);
            if cancel {
                let reply = request(json!({"operation":"cancelSignIn","id":attempt["id"]})).await?;
                assert_eq!(reply["value"]["attempt"]["phase"], "cancelled");
            } else {
                let reply = http.get(format!("{callback}?code=test&state={}",args["state"].as_str().unwrap())).send().await.map_err(io::Error::other)?;
                assert_eq!(reply.status(),302);
                loop {
                    let frame = watch().await?;
                    assert!(!frame.to_string().contains(token));
                    if frame["value"]["state"]["status"] == "credential-stored" { break; }
                }
                assert_eq!(request(json!({"operation":"signOut","client":client})).await?["ok"],true);
                while watch().await?["value"]["state"]["status"] != "signed-out" {}
            }
            assert!(http.get(callback).send().await.is_err());
        }
        platform.await??;
        fs::write(&patch, "- id: ui-settings-account\n  disabled: true\n")?;
        assert_eq!(start().await.unwrap_err().kind(),io::ErrorKind::WouldBlock);
        panel.request(home, "describe".into(), json!({})).await?;
        assert_eq!(start().await.unwrap_err().kind(),io::ErrorKind::PermissionDenied);
        Ok(())
    }).await.map_err(|_|io::ErrorKind::TimedOut)?
}

#[tokio::test]
#[ignore = "uses the locked Desktop model directory and credential controller"]
async fn installed_model_settings_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    let patch = profile.join("cordis.patch.yml");
    let key = "DSHR_TEST_MODEL_API_KEY";
    fs::write(&patch, format!("- id: llm-deepseek\n  config:\n    apiKeyEnv: {key}\n"))?;
    let panel = Settings::default();
    let call = |input| panel.request(home, "models".into(), input);
    let describe = || call(json!({"operation":"describe","refs":[key]}));
    assert!(describe().await.is_err());
    panel.request(home, "describe".into(), json!({})).await?;
    let directory = call(json!({"operation":"listConfigurableProviders"})).await?;
    assert!(directory["value"].as_array().unwrap().iter().any(|row| row["settingsNs"] == "llm-pi-ai"));
    assert_eq!(describe().await?["value"][key]["configured"], false);
    let secret = "synthetic-model-key-rt03-test";
    assert!(call(json!({"operation":"set","ref":"UNRELATED","value":secret})).await.is_err());
    assert!(call(json!({"operation":"resolve","ref":key})).await.is_err());
    let save = call(json!({"operation":"set","ref":key,"value":secret})).await?;
    assert_eq!(save["ok"], true);
    assert!(!save.to_string().contains(secret));
    let info = describe().await?;
    assert_eq!(info["value"][key]["configured"], true);
    assert!(!info.to_string().contains(secret));
    let file = home.join("official-desktop/.credentials.yaml");
    assert!(fs::read_to_string(&file)?.contains(key));
    assert_eq!(call(json!({"operation":"unset","ref":key})).await?["ok"], true);
    assert_eq!(describe().await?["value"][key]["configured"], false);
    fs::write(patch, "- id: ui-settings-models\n  disabled: true\n")?;
    assert_eq!(describe().await.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    panel.request(home, "describe".into(), json!({})).await?;
    assert_eq!(describe().await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    Ok(())
}

#[tokio::test]
#[ignore = "uses the locked Desktop settings and MCP schemas"]
async fn installed_settings_mutations_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let patch = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
    let panel = Settings::default();
    let read = || panel.request(home, "describe".into(), json!({}));
    let write = |ns: &str, revision: u64, ops: Value| panel.request(home, "mutate".into(),
        json!({"ns":ns,"expectedRevision":revision,"ops":ops}));
    let section = |view: &Value, ns: &str| view["value"]["namespaces"].as_array().unwrap().iter()
        .find(|row| row["ns"] == ns).unwrap_or_else(|| panic!("missing {ns}")).clone();
    let initial = read().await?;
    let permission = section(&initial, "permission");
    let first = permission["revision"].as_u64().unwrap();
    let mcp = section(&initial, "mcp-manager")["revision"].as_u64().unwrap();
    let set = json!([{"op":"set","path":["defaultPreset"],"value":"read-only"}]);
    let changed = write("permission", first, set.clone()).await?;
    assert_eq!(changed["value"]["value"]["defaultPreset"], "read-only", "{changed}");
    assert_eq!(write("permission", first, set).await.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(section(&read().await?, "mcp-manager")["revision"], mcp);
    let create = json!([{"op":"set","path":["servers","fixture"],"value":{
        "transport":"stdio","command":"unused","args":["a","b"],"enabled":false
    }}]);
    let added = write("mcp-manager", mcp, create).await?;
    assert_eq!(added["ok"], true, "{added}");
    let revision = added["value"]["revision"].as_u64().unwrap();
    let before = fs::read_to_string(&patch)?;
    let invalid = json!([{"op":"set","path":["servers","fixture","transport"],"value":"sse"}]);
    assert_eq!(write("mcp-manager", revision, invalid).await?["ok"], false);
    let out_of_range = json!([{"op":"unset","path":["servers","fixture","args","2"]}]);
    assert!(write("mcp-manager", revision, out_of_range).await.is_err());
    assert_eq!(fs::read_to_string(&patch)?, before);
    let edit = json!([
        {"op":"unset","path":["servers","fixture","args","0"]},
        {"op":"set","path":["servers","fixture","args","1"],"value":"c"}
    ]);
    let updated = write("mcp-manager", revision, edit).await?;
    assert_eq!(updated["value"]["value"]["servers"]["fixture"]["args"], json!(["b","c"]), "{updated}");
    let reset = write("permission", changed["value"]["revision"].as_u64().unwrap(),
        json!([{"op":"unset","path":["defaultPreset"]}])).await?;
    assert_eq!(reset["value"]["value"], permission["value"]);
    assert!(reset["value"]["user"].get("defaultPreset").is_none());
    let latest = updated["value"]["revision"].as_u64().unwrap();
    fs::write(&patch, format!("{}\n# external write\n", fs::read_to_string(&patch)?))?;
    let remove = json!([{"op":"unset","path":["servers","fixture"]}]);
    assert_eq!(write("mcp-manager", latest, remove.clone()).await.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    let refreshed = section(&read().await?, "mcp-manager");
    let removed = write("mcp-manager", refreshed["revision"].as_u64().unwrap(), remove).await?;
    assert_eq!(removed["ok"], true);
    assert!(removed["value"]["value"]["servers"].get("fixture").is_none());
    assert!(fs::read_to_string(&patch)?.contains("# external write"));
    Ok(())
}

#[tokio::test]
#[ignore = "uses the locked Desktop model discovery against a local HTTP stub"]
async fn installed_model_discovery_without_host() -> io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        for status_ok in [true, false] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let read = socket.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..read]);
            assert!(req.starts_with("GET /v1/models "), "{req}");
            if status_ok {
                assert!(req.to_ascii_lowercase().contains("authorization: bearer test-discover-key"), "{req}");
                let body = r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"o3-mini"}]}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            } else {
                let body = r#"{"error":"unauthorized"}"#;
                let response = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        }
    });

    let root = tempfile::tempdir()?;
    let home = root.path();
    let panel = Settings::default();
    panel.request(home, "describe".into(), json!({})).await?;

    let base_url = format!("http://{addr}/v1");
    let found = panel
        .request(
            home,
            "models".into(),
            json!({
                "operation": "discoverModels",
                "ns": "llm-pi-ai",
                "request": {
                    "baseURL": base_url,
                    "api": "openai-completions",
                    "apiKey": "test-discover-key"
                }
            }),
        )
        .await?;
    assert_eq!(found["ok"], true, "{found}");
    assert_eq!(
        found["value"],
        json!([{"id": "gpt-4o", "name": "gpt-4o"}, {"id": "o3-mini", "name": "o3-mini"}]),
        "{found}"
    );

    let rejected = panel
        .request(
            home,
            "models".into(),
            json!({
                "operation": "discoverModels",
                "ns": "llm-pi-ai",
                "request": {
                    "baseURL": base_url,
                    "api": "openai-completions",
                    "apiKey": "bad-key"
                }
            }),
        )
        .await?;
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert!(
        rejected["error"]["message"]
            .as_str()
            .is_some_and(|msg| !msg.is_empty()),
        "{rejected}"
    );

    server.await.unwrap();
    Ok(())
}
