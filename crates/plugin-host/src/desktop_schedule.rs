use crate::executor::Executor;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

const SOURCE: &str = concat!(
    include_str!("desktop-mcp-dispatch.mjs"),
    "\n",
    include_str!("profile-runtime.mjs"),
    "\n",
    include_str!("desktop-plugin.mjs"),
    "\n",
    include_str!("desktop-delivery.mjs"),
    "\n",
    include_str!("desktop-schedule.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub struct DesktopScheduleWorker(Executor);

impl DesktopScheduleWorker {
    pub async fn open(executable: &Path, home: &Path) -> io::Result<Self> {
        let desktop = home.join("official-desktop");
        Executor::open_desktop_plugin(
            SOURCE,
            executable,
            &desktop,
            json!({"storage":desktop.join("storages")}),
        )
        .await
        .map(Self)
    }

    // Timer callbacks do not belong to a particular tool call. Keep their
    // subscription on its own executor lane until Core releases the service.
    pub async fn listen(
        &self,
        callback: &mut impl FnMut(&str, Value) -> io::Result<Value>,
    ) -> io::Result<Value> {
        self.0
            .request_on_caller("schedule/listen", Value::Null, callback, None)
            .await
    }

    pub async fn request(&self, args: Value) -> io::Result<Value> {
        self.0
            .request_adapter(
                "schedule/request",
                "schedule/next",
                args,
                None,
                Duration::from_secs(60),
            )
            .await
    }

    pub async fn close(&self) {
        self.0.stop().await
    }
}
