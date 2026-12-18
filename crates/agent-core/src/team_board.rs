use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use dshr_plugin_host::{ToolWorker, UpstreamTeam};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::team_cli::{TEAM_TOOLS, TeamSettings};
use crate::{Cancellation, InteractiveTeam, Session, ToolCall};

pub(crate) struct TeamBoard {
    settings: Value,
    host: ToolWorker,
    worker: Mutex<Option<(Runtime, UpstreamTeam)>>,
    requests: mpsc::Sender<MemberCall>,
    pending: Mutex<mpsc::Receiver<MemberCall>>,
}

struct MemberCall {
    snapshot: Value,
    call: ToolCall,
    cancel: Cancellation,
    reply: mpsc::Sender<io::Result<Value>>,
}

impl TeamBoard {
    pub(crate) fn new(
        team: &InteractiveTeam,
        home: &Path,
        root: &Path,
        session: &Session,
    ) -> io::Result<Self> {
        let settings = TeamSettings::board_worker(root, session.workspace(), &team.config)?;
        let (requests, pending) = mpsc::channel();
        Ok(Self {
            settings,
            host: ToolWorker::for_desktop_scope(
                crate::plugin_runtime(),
                &team.executable,
                home,
                Duration::from_secs(8),
            )?,
            worker: Mutex::new(None),
            requests,
            pending: Mutex::new(pending),
        })
    }

    pub(crate) fn submit(
        &self,
        root_id: &str,
        child: &Session,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        cancel.check()?;
        if !TEAM_TOOLS.contains(&call.name.as_str())
            || child.header()["parentSession"] != root_id
            || crate::subagent_control::delegated_root(child, cancel)?
                .is_none_or(|root| root.header()["id"] != root_id)
        {
            return Ok(member_unavailable());
        }
        let (reply, response) = mpsc::channel();
        self.requests
            .send(MemberCall {
                snapshot: json!({ "header": child.header(), "events": child.events() }),
                call: ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                },
                cancel: cancel.clone(),
                reply,
            })
            .map_err(|_| io::Error::other("Team board is closed"))?;
        loop {
            cancel.check()?;
            match response.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Team board is closed"));
                }
            }
        }
    }

    pub(crate) fn checkpoint(
        &self,
        session: &mut Session,
        cancel: &Cancellation,
        mut member_name: impl FnMut(&str) -> io::Result<Option<String>>,
    ) -> io::Result<()> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Team request queue is poisoned"))?;
        for mut request in pending.try_iter() {
            let id = request.snapshot["header"]["id"]
                .as_str()
                .unwrap_or_default();
            let result = if let Some(name) = member_name(id)?
                && !request.cancel.is_cancelled()
                && !cancel.is_cancelled()
            {
                request.snapshot["name"] = json!(name);
                self.execute(
                    session,
                    &request.call,
                    Some(&request.snapshot),
                    cancel,
                    &request.cancel,
                )
            } else {
                Ok(member_unavailable())
            };
            let _ = request.reply.send(result);
        }
        Ok(())
    }

    pub(crate) fn execute(
        &self,
        root: &mut Session,
        call: &ToolCall,
        member: Option<&Value>,
        cancel: &Cancellation,
        caller_cancel: &Cancellation,
    ) -> io::Result<Value> {
        cancel.check()?;
        if root.team_mode() != Some(true) {
            return Ok(member_unavailable());
        }
        // The root may be inside a PTC callback on its own Tokio runtime.
        // Keep the original task executor independent while retaining the root's write lease.
        thread::scope(|scope| {
            thread::Builder::new()
                .name("dshr-team-board".into())
                .spawn_scoped(scope, || {
                    let mut worker = self
                        .worker
                        .lock()
                        .map_err(|_| io::Error::other("Team executor is poisoned"))?;
                    if worker.is_none() {
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()?;
                        let original = runtime
                            .block_on(UpstreamTeam::open(&self.host, self.settings.clone()))?;
                        *worker = Some((runtime, original));
                    }
                    let (runtime, original) = worker.as_ref().expect("Team executor is open");
                    let request = json!({
                        "header": root.header(), "events": root.events(), "member": member,
                        "callId": call.id, "name": call.name, "arguments": call.arguments,
                    });
                    let response = runtime.block_on(original.execute(request, |seq, events| {
                        cancel.check()?;
                        caller_cancel.check()?;
                        root.commit_team_board(seq, events, call)
                    }));
                    if response.is_err() {
                        // A failed generation cannot be reused by the next member.
                        let _ = runtime.block_on(original.close());
                        *worker = None;
                    }
                    Ok(response?["result"].take())
                })?
                .join()
                .map_err(|_| io::Error::other("Team executor panicked"))?
        })
    }
}

pub(crate) fn board_grants() -> BTreeSet<String> {
    TEAM_TOOLS.map(str::to_owned).into()
}

pub(crate) fn member_unavailable() -> Value {
    let message = "Team tools require a live member of an enabled Team";
    json!({"isError": true, "content": [{"type": "text", "text": message}],
        "error": {"message": message, "info": {"name": "SubagentError", "code": "UNAUTHORIZED"}}})
}
