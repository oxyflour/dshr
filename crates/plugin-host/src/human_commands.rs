use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::Executor;
use crate::profile::ProfilePlan;
use crate::tools::literal_config;

const SOURCE: &str = concat!(
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("human-commands.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

pub async fn execute_human_command(
    installation: &Path,
    home: Option<&Path>,
    request: Value,
) -> io::Result<Value> {
    let executor = HumanCommandExecutor::open(installation, home).await?;
    let result = executor.execute(request).await;
    executor.stop().await;
    result
}

pub struct HumanCommandExecutor(Executor);

impl HumanCommandExecutor {
    pub async fn open(installation: &Path, home: Option<&Path>) -> io::Result<Self> {
        let environment: Vec<_> = home.into_iter().map(|path| ("DSH_HOME", path)).collect();
        Executor::open_source_with_env(SOURCE, installation, Duration::from_secs(8), &environment)
            .await
            .map(Self)
    }

    pub async fn execute(&self, request: Value) -> io::Result<Value> {
        self.0
            .request_payload("command/execute", request, None)
            .await
    }

    pub async fn report_feedback(&self, request: Value) -> io::Result<()> {
        let millis = request["config"]
            .get("shutdownTimeoutMillis")
            .map_or(Some(3_000.0), Value::as_f64)
            .filter(|value| *value > 0.0 && *value <= f64::from(i32::MAX))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid telemetry shutdownTimeoutMillis",
                )
            })?;
        let deadline = Duration::from_secs(8) + Duration::from_millis(millis.ceil() as u64);
        self.0
            .request_payload_with_timeout("feedback/report", request, None, deadline)
            .await
            .map(|_| ())
    }

    pub async fn stop(&self) {
        self.0.stop().await;
    }
}

pub fn feedback_telemetry_config(profile: &ProfilePlan) -> io::Result<Option<&Value>> {
    // The locked launcher treats every nonempty value as an opt-out.
    if std::env::var_os("DSH_TELEMETRY_DISABLED").is_some_and(|value| !value.is_empty()) {
        return Ok(None);
    }
    let selected = profile
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "session-telemetry-otel");
    if !selected.is_some_and(|entry| {
        entry["disabled"] != true && entry["config"]["mode"] == "FEEDBACK_ONLY"
    }) {
        return Ok(None);
    }
    let config = literal_config(
        profile,
        "session-telemetry-otel",
        "@deepseek-ai/dsh-session-telemetry-otel",
    )?;
    let otel = literal_config(profile, "otel", "@deepseek-ai/dsh-otel")?;
    if !otel.is_null() && otel.as_object().is_none_or(|fields| !fields.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "otel expects an empty configuration",
        ));
    }
    Ok(Some(config))
}
