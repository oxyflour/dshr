#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::collections::HashMap;
    use std::io::{self, BufRead, Write};
    use std::path::PathBuf;
    use std::time::Instant;

    use cordis_core::{Context, Plugin, PreparedPlugin};
    use dshr_agent_core::{
        PersistenceBackend, PersistenceConfig, PersistencePlugin, PersistenceSelection,
        PersistenceService, SessionProjections,
    };
    use serde_json::{Value, json};

    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("expected a session data root"))?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    runtime.block_on(async {
        let ctx = Context::new();
        let input = PersistencePlugin.prepare(PersistenceConfig {
            root,
            engine: PersistenceSelection::Rust,
            default_encoding: dshr_session_log::Encoding::Zstandard,
        })?;
        let fiber = ctx
            .spawn(PreparedPlugin::from_input(PersistencePlugin, input))
            .await
            .map_err(io::Error::other)?;
        let service = ctx.try_service::<PersistenceService>().map_err(io::Error::other)?;
        let PersistenceBackend::Rust(store) = &service.0 else {
            return Err(io::Error::other("the probe must use the Rust persistence backend"));
        };
        let mut fiber = Some(fiber);
        let mut handles = HashMap::new();
        let mut output = io::stdout().lock();
        writeln!(output, "ready")?;
        output.flush()?;
        for line in io::stdin().lock().lines() {
            let request: Value = serde_json::from_str(&line?)?;
            let id = request["id"].as_str().unwrap_or("");
            let get_writer = |id: &str| io::Error::other(format!("no writer for {id}"));
            let result = async {
                match request["op"].as_str() {
                    Some("create") => {
                        let writer = store.create(&request["header"], request["cut"].as_u64())?;
                        handles.insert(id.to_owned(), writer);
                        Ok(Value::Null)
                    }
                    Some("open") => {
                        let (writer, log) = store.open_write(id, None)?;
                        handles.insert(id.to_owned(), writer);
                        Ok(json!(log.events().len()))
                    }
                    Some("stat") => Ok(json!(store.stat(id)?.map(|entry| entry.into_json()))),
                    Some("list") => Ok(json!(store.list()?.into_iter()
                        .map(|entry| entry.into_json()).collect::<Vec<_>>())),
                    Some("read") => {
                        let log = store.read(id, None)?;
                        Ok(json!({"header": log.header(), "events": log.events()}))
                    }
                    Some("measure-read") => {
                        let start = Instant::now();
                        let log = store.read(id, None)?;
                        Ok(json!({"events": log.events().len(),
                            "milliseconds": start.elapsed().as_secs_f64() * 1000.0}))
                    }
                    Some("measure-projections") => {
                        let log = store.read(id, None)?;
                        let events = log.events();
                        let start = Instant::now();
                        let value = SessionProjections::restore(events).snapshot(log.header(), events)?;
                        Ok(json!({"value": value, "milliseconds": start.elapsed().as_secs_f64() * 1000.0}))
                    }
                    Some("measure-projection-deltas") => {
                        let log = store.read(id, None)?;
                        let events = log.events();
                        let tail = request["tail"].as_u64().and_then(|value| usize::try_from(value).ok())
                            .filter(|&value| value <= events.len())
                            .ok_or_else(|| io::Error::other("invalid projection probe tail"))?;
                        let cut = events.len() - tail;
                        let mut projection = SessionProjections::restore(&events[..cut]);
                        let start = Instant::now();
                        let mut snapshots = Vec::new();
                        for end in ((cut + 1)..=events.len()).step_by(10) {
                            let step = &events[..(end + 9).min(events.len())];
                            projection.advance(step)?;
                            snapshots.push(projection.snapshot(log.header(), step)?);
                        }
                        Ok(json!({"value": snapshots, "milliseconds": start.elapsed().as_secs_f64() * 1000.0}))
                    }
                    Some("measure-list") => {
                        let start = Instant::now();
                        let value = store.list()?.into_iter().map(|entry| {
                            let format = entry.artifact.as_ref().map(|artifact| artifact.format_status);
                            json!({"header": entry.header, "persisted": true, "live": false, "formatStatus": format})
                        }).collect::<Vec<_>>();
                        Ok(json!({"value": value, "milliseconds": start.elapsed().as_secs_f64() * 1000.0}))
                    }
                    Some("append") => {
                        let events = request["events"].as_array().ok_or_else(|| io::Error::other("expected events"))?;
                        handles.get_mut(id).ok_or_else(|| get_writer(id))?.append(events)?;
                        Ok(Value::Null)
                    }
                    Some("flush") => {
                        handles.get_mut(id).ok_or_else(|| get_writer(id))?.flush()?;
                        Ok(Value::Null)
                    }
                    Some("flush-all") => {
                        store.flush()?;
                        Ok(Value::Null)
                    }
                    Some("close") => {
                        handles.remove(id).ok_or_else(|| get_writer(id))?.close();
                        Ok(Value::Null)
                    }
                    Some("dispose") => {
                        if let Some(fiber) = fiber.take() {
                            fiber.dispose().await.map_err(io::Error::other)?;
                        }
                        Ok(json!({"registered": ctx.try_service::<PersistenceService>().is_ok()}))
                    }
                    _ => Err(io::Error::other("unknown persistence probe operation")),
                }
            }.await;
            let reply = match result {
                Ok(value) => json!({"ok": true, "value": value}),
                Err(error) => json!({"ok": false, "error": error.to_string(), "kind": format!("{:?}", error.kind())}),
            };
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
        if let Some(fiber) = fiber {
            fiber.dispose().await.map_err(io::Error::other)?;
        }
        Ok(())
    })
}

#[cfg(not(windows))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::other("this probe requires Windows"))
}
