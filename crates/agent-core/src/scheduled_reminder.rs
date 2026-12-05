use std::io;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Session, invalid};

/// One follow-up produced by the official Schedule runtime.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduledReminder {
    pub message_id: String,
    pub text: String,
    pub title: Option<ScheduledSessionTitle>,
}

/// Initial title of a reserved destination, supplied by the original scheduler.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduledSessionTitle {
    pub text: String,
    pub max_bytes: usize,
}

/// Admission is durable in both cases. A pending message can wake its session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScheduleAdmission {
    Pending,
    AlreadyAdmitted,
}

impl ScheduledReminder {
    pub(crate) fn admit(&self, session: &mut Session) -> io::Result<ScheduleAdmission> {
        check_target(session.header())?;
        if self.message_id.trim().is_empty() || self.text.trim().is_empty() {
            return Err(invalid(
                "schedule reminder requires an identity and visible text",
            ));
        }
        let message = json!({
            "id": self.message_id,
            "role": "user",
            "source": {"kind": "schedule"},
            "content": [{"type": "text", "text": self.text}],
        });
        let previous = session
            .local_events()
            .iter()
            .flat_map(recorded_messages)
            .find(|previous| previous["id"] == self.message_id);
        let admission = match previous {
            Some(previous) if previous != &message => {
                return Err(invalid(
                    "schedule reminder ID already has different content",
                ));
            }
            Some(_) if !session.inbox.has_schedule_wake(&self.message_id) => {
                ScheduleAdmission::AlreadyAdmitted
            }
            Some(_) => ScheduleAdmission::Pending,
            None => {
                if let Some(title) = &self.title
                    && !has_title(session.events())
                    && let Some(title) =
                        crate::interactive_sessions::normalize_title(&title.text, title.max_bytes)
                {
                    session.commit(vec![crate::interactive_sessions::manual_title_event(
                        &title,
                    )])?;
                }
                session.queue_background_messages(vec![message], true)?;
                ScheduleAdmission::Pending
            }
        };
        session.flush()?;
        Ok(admission)
    }
}

pub(crate) fn has_title(events: &[Value]) -> bool {
    events.iter().any(|event| event["type"] == "session/title")
}

pub(crate) fn check_target(header: &Value) -> io::Result<()> {
    let delegated = header["origin"] == "subagent"
        || header["delegationDepth"]
            .as_u64()
            .is_some_and(|depth| depth > 0);
    if delegated {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "subagent sessions cannot receive scheduled reminders",
        ));
    }
    Ok(())
}

fn recorded_messages(event: &Value) -> &[Value] {
    match event["type"].as_str() {
        Some("user/message") => std::slice::from_ref(&event["data"]),
        Some("agent/inbox/spliced") => event["data"]["inserted"]
            .as_array()
            .map_or(&[], Vec::as_slice),
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_rejects_delegation_and_accepts_root_forks() -> io::Result<()> {
        for child in [json!({"delegationDepth": 1}), json!({"origin": "subagent"})] {
            assert_eq!(
                check_target(&child).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        check_target(&json!({"delegationDepth": 0, "forkedFrom": "root"}))
    }
}
