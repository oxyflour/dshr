//! Read-only descriptors for bundled schedule schemas and command-source dispatch.
//! No model output, user sessions, executable handles or live generations.
//! The installed schedule/catalog parity test compares every field.
use crate::compatibility_host::McpChannel;
use dshr_agent_core::Cancellation;
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};

#[cfg(test)]
pub(super) const CATALOG: &str = include_str!("../compat/stock-turn.json");
const SCHEDULE: &str = include_str!("../compat/stock-schedule.json");

#[cfg(test)]
fn catalog(preset: Option<&str>) -> io::Result<Value> {
    if preset == Some("minimal") {
        return Ok(json!({"definitions":[],"instructions":[]}));
    }
    if !matches!(preset, None | Some("standard" | "ptc" | "cordis")) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(serde_json::from_str(SCHEDULE)?)
}

#[cfg(test)]
pub(super) fn verify_schedule(actual: &Value, preset: Option<&str>) -> io::Result<()> {
    verify_schema(actual, catalog(preset)?)
}

fn verify_schema(actual: &Value, expected: Value) -> io::Result<()> {
    let mut normalized = actual.clone();
    if let Some(rows) = normalized["definitions"].as_array_mut() {
        for row in rows {
            if let Some(obj) = row.as_object_mut() {
                obj.remove("generation");
            }
        }
    }
    if normalized != expected {
        return Err(io::Error::other("定时任务工具目录已变化，请重新发起回合。"));
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct ToolSource(pub async_channel::Sender<PendingConnection>);

pub(super) struct PendingConnection {
    cancel: Cancellation,
    deadline: Instant,
    reply: std::sync::mpsc::Sender<Option<McpChannel>>,
}

impl PendingConnection {
    pub(super) fn resolve(self, connect: impl FnOnce() -> Option<McpChannel>) {
        if self.cancel.check().is_ok() && Instant::now() < self.deadline {
            let _ = self.reply.send(connect());
        }
    }
}

impl ToolSource {
    fn connection(&self, cancel: &Cancellation) -> io::Result<McpChannel> {
        cancel.check()?;
        let (reply, recv) = std::sync::mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(30);
        let closed = || io::Error::other("当前工具服务不可用。");
        self.0
            .try_send(PendingConnection {
                cancel: cancel.clone(),
                deadline,
                reply,
            })
            .map_err(|_| closed())?;
        loop {
            cancel.check()?;
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match recv.recv_timeout(Duration::from_millis(50)) {
                Ok(channel) => return channel.ok_or_else(closed),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(closed()),
            }
        }
    }

    pub(super) fn schedule(
        &self,
        schema: crate::delegation_preferences::ScheduleSchema,
        mut request: Value,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        cancel.check()?;
        let preset = request["preset"].as_str();
        if matches!(schema, crate::delegation_preferences::ScheduleSchema::Live) {
            // Non-bundled scopes get their actual definitions and generations
            // from the scheduler's validated lease, including custom presets.
            request["onlySchedule"] = json!(true);
            return self.connection(cancel)?.request(
                request,
                Some(Duration::from_secs(60)),
                cancel,
            );
        }
        if request["operation"] == "catalog" {
            let mut value: Value = serde_json::from_str(SCHEDULE)?;
            for (index, row) in value["definitions"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                row["generation"] = json!(index);
            }
            return Ok(value);
        }
        if request["operation"] != "execute" {
            return Err(io::Error::other("定时任务配置已变化，请重新发起回合。"));
        }
        // A menu row is never an execution capability. Resolve the current
        // tool and compare its full schema and instructions before dispatch.
        let channel = self.connection(cancel)?;
        let current = channel.request(
            json!({"operation":"catalog","includeSchedule":true,"onlySchedule":true,"preset":preset,
            "session":request["rootSession"],"workspace":request["workspace"]}),
            Some(Duration::from_secs(30)),
            cancel,
        )?;
        verify_schema(&current, serde_json::from_str(SCHEDULE)?)?;
        let row = current["definitions"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == request["name"]))
            .ok_or(io::ErrorKind::PermissionDenied)?;
        request["generation"] = json!(
            row["generation"]
                .as_u64()
                .ok_or(io::ErrorKind::InvalidData)?
        );
        channel.request(request, None, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_or_cancelled_connections_never_start_a_service() {
        for expired in [false, true] {
            let cancel = Cancellation::default();
            let mut deadline = Instant::now();
            if !expired {
                deadline += Duration::from_secs(30);
                cancel.cancel();
            }
            let (reply, recv) = std::sync::mpsc::channel();
            PendingConnection {
                cancel,
                deadline,
                reply,
            }
            .resolve(|| panic!("stale request"));
            assert!(recv.recv().is_err());
        }
        assert!(catalog(Some("custom")).is_err());
    }
}
