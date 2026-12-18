use super::RequestEncoding;
use crate::desktop_shared::DesktopShared;
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub(super) struct Scope {
    host: Arc<DesktopShared>,
    token: String,
    closed: AtomicBool,
}

impl Scope {
    pub(super) async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
    ) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let scope = Self {
            host: owner.acquire(executable, home).await?,
            token: NEXT.fetch_add(1, Ordering::Relaxed).to_string(),
            closed: AtomicBool::new(false),
        };
        scope
            .host
            .request("scope/open", json!({"token":scope.token}))
            .await?;
        Ok(scope)
    }

    pub(super) fn pid(&self) -> io::Result<u32> {
        self.host
            .transport
            .pid()
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    pub(super) fn is_alive(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && self.host.transport.is_alive()
    }

    pub(super) async fn request<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &self,
        method: &str,
        input: Value,
        mut callback: Option<&mut C>,
        encoding: RequestEncoding<'_>,
    ) -> io::Result<Value> {
        if !self.is_alive() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let next = match encoding {
            RequestEncoding::Paged(next) => Some(next),
            _ => None,
        };
        let mut text = String::new();
        let mut receive = |op: &str, value: Value| {
            if next.is_some() && op == "result/chunk" {
                text.push_str(value.as_str().ok_or(io::ErrorKind::InvalidData)?);
                Ok(Value::Null)
            } else {
                callback
                    .as_deref_mut()
                    .ok_or(io::ErrorKind::PermissionDenied)?(op, value)
            }
        };
        let mut guard = Pending(Some(self));
        let reply = self
            .host
            .transport
            .dispatch(
                "scope/request",
                json!({"token":self.token,"method":method,"input":input,"next":next}),
                None,
                Some(&mut receive),
            )
            .await?;
        let value = if next.is_some() {
            if reply != true {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            serde_json::from_str(&text)?
        } else {
            reply
        };
        guard.0 = None;
        Ok(value)
    }

    pub(super) async fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self
                .host
                .request("scope/close", json!({"token":self.token}))
                .await;
        }
    }

    fn retire(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.host
                .clone()
                .dispose("scope/close", json!({"token":self.token}));
        }
    }
}

// Cancellation or a lost page must never leave mutable adapter state reusable.
struct Pending<'a>(Option<&'a Scope>);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(scope) = self.0 {
            scope.retire();
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.retire();
    }
}
