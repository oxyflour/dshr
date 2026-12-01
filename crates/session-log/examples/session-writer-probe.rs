#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::env;
    use std::fs;
    use std::io::{self, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;
    use std::time::Instant;

    use dshr_session_log::{
        Encoding, SessionLog, SessionPersistence, SessionWriteLease, V4SessionWriter,
    };
    use serde_json::{Value, json};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let args: Vec<_> = env::args_os().skip(1).collect();
    let wait = || -> io::Result<()> {
        println!("locked");
        io::stdout().flush()?;
        io::copy(&mut io::stdin().lock(), &mut io::sink())?;
        Ok(())
    };
    match args.as_slice() {
        [command, artifact] if command == "hold" => {
            let _writer = V4SessionWriter::open(Path::new(artifact))?;
            wait()
        }
        [command, directory] if command == "hold-lease" => {
            let _lease = SessionWriteLease::acquire(Path::new(directory))?;
            wait()
        }
        [command, artifact] if command == "block-replace" => {
            let _file = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(artifact)?;
            wait()
        }
        [command, root, cwd, id] if command == "hold-session" || command == "append-session" => {
            let header = json!({"type": "session", "version": 4, "createdAt": 0,
                "isSeeded": false, "delegationDepth": 0,
                "id": id.to_str(), "cwd": cwd.to_str(),
            });
            let service = SessionPersistence::new(Path::new(root), Encoding::Zstandard)?;
            let (mut writer, _log) =
                service.open_write(header["id"].as_str().unwrap(), Some(&header))?;
            if command == "append-session" {
                let events: Vec<Value> = serde_json::from_reader(io::stdin().lock())?;
                writer.append(&events)
            } else {
                wait()
            }
        }
        [command, artifact] if command == "append" => {
            let events: Vec<Value> = serde_json::from_reader(io::stdin().lock())?;
            V4SessionWriter::open(Path::new(artifact))?.append(&events)
        }
        [command, root, encoding] if command == "create" => {
            let encoding = parse_encoding(encoding.as_os_str())?;
            let (header, batches): (Value, Vec<Vec<Value>>) =
                serde_json::from_reader(io::stdin().lock())?;
            let mut batches = batches.into_iter();
            let initial = batches.next().unwrap_or_default();
            let start = Instant::now();
            let mut writer = V4SessionWriter::create(Path::new(root), encoding, &header, &initial)?;
            for batch in batches {
                writer.append(&batch)?;
            }
            drop(writer);
            println!(
                "{}",
                json!({"milliseconds": start.elapsed().as_secs_f64() * 1000.0})
            );
            Ok(())
        }
        [command, artifact, encoding] if command == "read" => {
            let encoding = parse_encoding(encoding.as_os_str())?;
            let start = Instant::now();
            let log = SessionLog::decode(&fs::read(Path::new(artifact))?, encoding)?;
            println!(
                "{}",
                json!({
                    "milliseconds": start.elapsed().as_secs_f64() * 1000.0,
                    "events": log.events().len(),
                    "tail": log.tail().as_str(),
                })
            );
            Ok(())
        }
        [command, artifact] if command == "frames" => {
            let bytes = fs::read(artifact)?;
            let mut frames = Vec::new();
            let mut offset = 0;
            while offset < bytes.len() {
                let size = zstd::zstd_safe::find_frame_compressed_size(&bytes[offset..])
                    .map_err(|code| io::Error::other(zstd::zstd_safe::get_error_name(code)))?;
                let end = offset + size;
                let decoded = zstd::stream::decode_all(&bytes[offset..end])?;
                let records: Vec<Value> = decoded
                    .split(|byte| *byte == b'\n')
                    .filter(|line| !line.is_empty())
                    .map(serde_json::from_slice)
                    .collect::<Result<_, _>>()?;
                frames.push(json!({"offset":offset,"end":end,"count":records.len(),
                    "firstSeq":records.first().and_then(|row| row["seq"].as_u64()),
                    "lastSeq":records.last().and_then(|row| row["seq"].as_u64())}));
                offset = end;
            }
            println!("{}", json!(frames));
            Ok(())
        }
        _ => Err(io::Error::other(concat!(
            "usage: session-writer-probe <hold|append|block-replace> <artifact> | hold-lease <directory>",
            " | <hold-session|append-session> <root> <cwd> <id> | create <root> <jsonl|zstd> | read <artifact> <jsonl|zstd> | frames <artifact>"
        ))),
    }
}

#[cfg(windows)]
fn parse_encoding(arg: &std::ffi::OsStr) -> std::io::Result<dshr_session_log::Encoding> {
    match arg.to_str() {
        Some("jsonl") => Ok(dshr_session_log::Encoding::Jsonl),
        Some("zstd") => Ok(dshr_session_log::Encoding::Zstandard),
        _ => Err(std::io::Error::other("expected jsonl or zstd")),
    }
}

#[cfg(not(windows))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::other("this writer probe requires Windows"))
}
