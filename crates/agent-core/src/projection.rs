use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::invalid;
use crate::permission::{PermissionEvents, Permissions};
use crate::recovery::RecoveryPosition;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionTodo {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// Incremental index of built-in session state.
///
/// Feed the same append-only committed log to each call. Recreate the index if a
/// session is reopened against a different log or restored from a shorter cut.
#[derive(Default)]
pub struct SessionProjections {
    seen: usize,
    title: Option<usize>,
    directory: Option<usize>,
    todos: Option<usize>,
    plan_active: bool,
    plan_entered: bool,
    plan_requested: Option<bool>,
    plan_command: Option<(String, bool)>,
    plan_at_header: Option<bool>,
    permissions: PermissionEvents,
    seed_boundary: bool,
    pub(crate) recovery: RecoveryPosition,
}

impl SessionProjections {
    pub(crate) fn has_title(&self) -> bool {
        self.title.is_some()
    }

    pub fn restore(events: &[Value]) -> Self {
        let mut index = Self::default();
        index.fold(events);
        index
    }

    pub fn advance(&mut self, events: &[Value]) -> io::Result<()> {
        self.fold(
            events
                .get(self.seen..)
                .ok_or_else(|| invalid("projection log is shorter than the committed cut"))?,
        );
        Ok(())
    }

    fn fold(&mut self, next: &[Value]) {
        for (offset, event) in next.iter().enumerate() {
            let index = self.seen + offset;
            let position = Some(index);
            match event["type"].as_str() {
                Some("session/title") => self.title = position,
                Some("working-directory/change") => self.directory = position,
                Some("todo/write") => self.todos = position,
                Some("plan/mode") => {
                    if let Some(active) = event["data"]["active"].as_bool() {
                        self.plan_active = active;
                        self.plan_entered |= active;
                        self.plan_requested = None;
                    }
                }
                Some("command/run") if event["data"]["name"] == "plan" => {
                    if let (Some(id), Some(args)) = (
                        event["data"]["commandId"].as_str(),
                        event["data"]["args"].as_str(),
                    ) {
                        self.plan_command =
                            Some((id.into(), crate::human_commands::js_trim(args) != "off"));
                    }
                }
                Some("command/done")
                    if self
                        .plan_command
                        .as_ref()
                        .is_some_and(|(id, _)| event["data"]["commandId"] == *id) =>
                {
                    if let Some((_, active)) = self.plan_command.take()
                        && event["data"]["kind"] == "success"
                    {
                        self.plan_requested = (active != self.plan_active).then_some(active);
                    }
                }
                Some("request/header") => self.plan_at_header = Some(self.plan_active),
                Some(kind @ "turn/start") => {
                    self.todos = None;
                    self.recovery.observe(kind, index);
                }
                Some(kind @ "session/end-seed") => {
                    self.seed_boundary = true;
                    self.recovery.observe(kind, index);
                }
                Some(kind @ ("turn/end" | "compaction/start" | "compaction/end")) => {
                    self.recovery.observe(kind, index);
                }
                Some(kind @ ("permission/preset" | "sandbox/mode" | "approval/policy")) => {
                    self.permissions.fold(kind, self.seen + offset);
                }
                _ => (),
            }
        }
        self.seen += next.len();
    }

    pub(crate) fn permissions<'a>(&self, events: &'a [Value]) -> io::Result<Permissions<'a>> {
        self.permissions.restore(events)
    }

    pub(crate) fn plan_mode_status(&self) -> (bool, bool) {
        (self.plan_active, self.plan_entered)
    }

    pub(crate) fn plan_requested(&self) -> Option<bool> {
        self.plan_requested
    }

    pub(crate) fn plan_at_header(&self) -> Option<bool> {
        self.plan_at_header
    }

    pub(crate) fn has_seed_boundary(&self) -> bool {
        self.seed_boundary
    }

    pub(crate) fn recorded_directory<'a>(
        &self,
        events: &'a [Value],
    ) -> io::Result<Option<&'a Path>> {
        self.directory
            .map(|position| {
                events[position]["data"]["cwd"]
                    .as_str()
                    .map(Path::new)
                    .filter(|path| path.is_absolute())
                    .ok_or_else(|| invalid("recorded working directory must be an absolute path"))
            })
            .transpose()
    }

    pub fn snapshot(&self, header: &Value, events: &[Value]) -> io::Result<Value> {
        if self.seen != events.len() {
            return Err(invalid(
                "projection snapshot requires its committed log cut",
            ));
        }
        let title = self
            .title
            .map(|position| {
                events[position]["data"]["title"]
                    .as_str()
                    .filter(|title| !title.is_empty())
                    .ok_or_else(|| invalid("title projection requires nonempty text"))
            })
            .transpose()?;
        let directory = match self.recorded_directory(events)? {
            Some(cwd) => cwd.to_str(),
            None => header["cwd"].as_str(),
        };
        let todos = self.todo_list(events)?;
        let watermark = events.last().map_or(json!(-1), |last| last["seq"].clone());
        Ok(json!({
            "asOfSeq": watermark,
            "values": {"title": title, "workingDirectory": directory, "todos": todos},
        }))
    }

    pub(crate) fn todo_list(&self, events: &[Value]) -> io::Result<Option<Vec<SessionTodo>>> {
        self.todos
            .map(|position| todo_view(&events[position]["data"]))
            .transpose()
            .map(Option::flatten)
    }
}

fn todo_view(data: &Value) -> io::Result<Option<Vec<SessionTodo>>> {
    let list = data
        .get("todos")
        .ok_or_else(|| invalid("missing todo projection list"))?;
    if list.is_null() {
        return Ok(None);
    }
    let view = list
        .as_array()
        .ok_or_else(|| invalid("invalid todo projection list"))?
        .iter()
        .map(|item| {
            let content = item["content"]
                .as_str()
                .ok_or_else(|| invalid("invalid todo projection content"))?;
            let status = serde_json::from_value(item["status"].clone())
                .map_err(|_| invalid("invalid todo projection status"))?;
            Ok(SessionTodo {
                content: content.into(),
                status,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(Some(view))
}
