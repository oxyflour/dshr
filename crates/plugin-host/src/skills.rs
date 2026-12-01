use std::io::{self, Write};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};

use crate::{Executor, ToolWorker, profile::ProfilePlan, tools::native_tool_mounts};

const ADAPTER: &str = include_str!("skills.mjs");

pub struct UpstreamSkills(Arc<Executor>);

impl UpstreamSkills {
    pub fn settings(
        profile: Option<&ProfilePlan>,
        registry: Value,
        filesystem: Value,
        tool: Value,
    ) -> io::Result<Value> {
        Ok(
            json!({"mounts": native_tool_mounts(profile)?, "registry": registry, "filesystem": filesystem, "tool": tool}),
        )
    }

    pub async fn open(worker: &ToolWorker, settings: Value) -> io::Result<(Self, Value)> {
        let started = (std::env::var_os("DSHR_BENCH_SKILLS_STARTUP").as_deref()
            == Some("1".as_ref()))
        .then(Instant::now);
        let executor = worker.connect().await?;
        let connected = started.map(|_| Instant::now());
        let schema = executor
            .request(
                "skills/open",
                json!({"adapter": ADAPTER, "settings": settings, "measureStartup": started.is_some()}),
            )
            .await?;
        if let (Some(started), Some(connected)) = (started, connected) {
            let _ = writeln!(
                io::stderr().lock(),
                "DSHR_SKILLS_STARTUP {}",
                json!({
                    "connectMs": connected.duration_since(started).as_secs_f64() * 1_000.0,
                    "activateMs": connected.elapsed().as_secs_f64() * 1_000.0,
                })
            );
        }
        Ok((Self(executor), schema))
    }

    pub async fn request(
        &self,
        operation: &str,
        args: Value,
        mut access: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        self.0
            .request_paged(operation, args, Some(&mut access))
            .await
    }

    pub async fn is_alive(&self) -> bool {
        self.0.is_alive().await
    }
}
