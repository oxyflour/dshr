#![cfg(windows)]

use dshr_plugin_host::DesktopMcp;
use serde_json::{Value, json};
use std::{env, fs, io, path::PathBuf, time::Duration};

#[test]
#[ignore = "requires locked Desktop, Node 24 and the pinned read-only MCP server"]
fn filesystem_catalog_and_read_follow_the_owning_session() -> io::Result<()> {
    let executable = PathBuf::from(env::var_os("DSHR_DESKTOP_DSH").expect("locked Desktop path"));
    let server = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().parent().unwrap()
        .join("target/rt04-mcp-tools/node_modules/@modelcontextprotocol/server-filesystem/dist/index.js");
    assert!(server.is_file());
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let workspace = root.path().join("test workspace");
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    fs::create_dir_all(&workspace)?;
    let path = workspace.join("report.txt");
    let config = json!([{"id":"mcp-manager", "config":{"servers":{"files":{
        "transport":"stdio", "command":"node", "enabled":true,
        "args":[server, "--read-only", "--confine-roots", workspace]
    }}}}]);
    fs::write(
        profile.join("cordis.patch.yml"),
        serde_json::to_vec(&config)?,
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for (owner, other, text) in [
        ("first", "second", "first report"),
        ("second", "first", "updated report"),
    ] {
        fs::write(&path, text)?;
        let client = runtime.block_on(DesktopMcp::open(
            dshr_agent_core::plugin_runtime(),
            &executable,
            &home,
            owner,
        ))?;
        let send = |args| runtime.block_on(client.request(args, Duration::from_secs(15)));
        let catalog = send(json!({
            "operation":"catalog", "session":owner, "workspace":workspace, "preset":"standard"
        }))?;
        let name = "mcp__files__read_text_file";
        let definitions = catalog["definitions"].as_array().unwrap();
        assert!(
            !definitions
                .iter()
                .any(|row| row["name"] == "mcp__files__write_file")
        );
        let generation = &definitions
            .iter()
            .find(|row| row["name"] == name)
            .expect("read tool")["generation"];
        let read = |session: &str, generation: &Value| {
            send(json!({
                "operation":"execute", "session":session, "rootSession":session, "workspace":workspace,
                "name":name, "callId":format!("read-{session}"), "preset":"standard",
                "generation":generation, "arguments":json!({"path":path}).to_string()
            }))
        };
        assert!(read(other, generation)?.is_null());
        assert!(read(owner, &json!(-1))?.is_null());
        let result = read(owner, generation)?;
        assert_ne!(result["isError"], true, "{result}");
        assert_eq!(result["content"][0]["text"], text, "{result}");
        runtime.block_on(client.close());
    }
    assert!(!home.join("sessions").exists());
    Ok(())
}
