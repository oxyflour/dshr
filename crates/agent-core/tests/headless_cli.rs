#![cfg(windows)]

use std::{fs, io, process::Command};

use dshr_agent_core::new_id;
use serde_json::Value;

#[test]
fn scripted_headless_resumes_without_node() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("dshr-headless-{}", new_id()?));
    fs::create_dir(&root)?;
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_dshr"))
            .current_dir(&root)
            .env("PATH", "")
            .env("DSH_HOME", root.join("home"))
            .env("DSH_AGENTS_HOME", root.join("agents-home"))
            .env_remove("DSH_BUNDLED_SKILL_DIR")
            .arg(args[0])
            .arg("--data-dir")
            .arg(root.join("sessions"))
            .args(&args[1..])
            .output()
            .expect("start dshr");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 CLI output")
    };
    let records = |output: String| -> Vec<Value> {
        output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let history = |id: &str| -> Vec<Value> {
        let document: Value = serde_json::from_str(&run(&["history", "--session", id])).unwrap();
        document["events"].as_array().unwrap().clone()
    };

    fs::write(
        root.join("first.json"),
        r#"[{"calls":[{"name":"count_chars","arguments":{"text":"中文"}}]},{"text":["First turn."]}]"#,
    )?;
    let first = records(run(&[
        "headless",
        "--script",
        "first.json",
        "--allow-tool",
        "count_chars",
        "--json",
        "--",
        "Count the characters.",
    ]));
    assert_eq!(first[0]["type"], "session");
    let id = first[0]["sessionId"].as_str().unwrap();
    let final_record = first.last().unwrap();
    assert_eq!(final_record["type"], "final");
    assert_eq!(final_record["reason"]["kind"], "completed");
    assert_eq!(final_record["text"], "First turn.");
    let before = history(id);
    assert!(before.iter().any(|event| {
        event["type"] == "tool/result" && event["data"]["message"]["content"][0]["text"] == "2"
    }));

    fs::write(root.join("next.json"), r#"[{"text":["Second turn."]}]"#)?;
    let resumed = records(run(&[
        "headless",
        "--script",
        "next.json",
        "--session-id",
        id,
        "--json",
        "--",
        "Resume the session.",
    ]));
    assert_eq!(resumed[0]["sessionId"], id);
    let final_record = resumed.last().unwrap();
    assert_eq!(final_record["reason"]["kind"], "completed");
    assert_eq!(final_record["text"], "Second turn.");
    let after = history(id);
    assert!(after.starts_with(&before));
    assert_eq!(
        after
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .count(),
        2
    );
    assert!(
        after
            .iter()
            .enumerate()
            .all(|(seq, event)| event["seq"] == seq)
    );
    fs::remove_dir_all(root)
}
