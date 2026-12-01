use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use dshr_session_log::{Encoding, SessionLog};
use serde_json::json;

fn read(path: &Path) -> io::Result<SessionLog> {
    let encoding = match path.extension().and_then(OsStr::to_str) {
        Some("jsonl") => Encoding::Jsonl,
        Some("zstd") => Encoding::Zstandard,
        _ => {
            return Err(io::Error::other(
                "expected a .jsonl or .jsonl.zstd artifact",
            ));
        }
    };
    SessionLog::decode(&fs::read(path)?, encoding)
}

fn run(args: &[OsString]) -> io::Result<()> {
    let stdout = io::stdout();
    let mut output = stdout.lock();
    match args {
        #[cfg(windows)]
        [command, path]
            if matches!(
                command.to_str(),
                Some("upgrade-v0" | "upgrade-v1" | "upgrade-v2" | "upgrade-v3")
            ) =>
        {
            let path = Path::new(path);
            let (version, (path, log)) = match command.to_str() {
                Some("upgrade-v0") => (0, dshr_session_log::upgrade_v0(path)?),
                Some("upgrade-v1") => (1, dshr_session_log::upgrade_v1(path)?),
                Some("upgrade-v2") => (2, dshr_session_log::upgrade_v2(path)?),
                _ => (3, dshr_session_log::upgrade_v3(path)?),
            };
            serde_json::to_writer(
                &mut output,
                &json!({
                    "path": path, "sourceVersion": version, "targetVersion": 4, "events": log.events().len(),
                }),
            )?;
            writeln!(output)
        }
        [command, path] if command == "inspect" => {
            let log = read(Path::new(path))?;
            serde_json::to_writer(
                &mut output,
                &json!({
                    "header": log.header(),
                    "events": log.events(),
                    "tail": log.tail().as_str(),
                }),
            )?;
            writeln!(output)
        }
        [command, encoding, path] if command == "transcode" => {
            let encoding = match encoding.to_str() {
                Some("jsonl") => Encoding::Jsonl,
                Some("zstd") => Encoding::Zstandard,
                _ => return Err(io::Error::other("output encoding must be jsonl or zstd")),
            };
            read(Path::new(path))?.write(output, encoding)
        }
        _ => Err(io::Error::other(concat!(
            "usage: dshr-session-log inspect <artifact> | transcode <jsonl|zstd> <artifact>",
            " | (upgrade-v0 | upgrade-v1 | upgrade-v2 | upgrade-v3) <artifact> (Windows)"
        ))),
    }
}

fn main() -> io::Result<()> {
    run(&env::args_os().skip(1).collect::<Vec<_>>())
}
