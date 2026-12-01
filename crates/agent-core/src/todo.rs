use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io;

use dshr_agent_core::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

const STATUSES: [&str; 3] = ["pending", "in_progress", "completed"];

pub struct TodoTool {
    allow_parallel: bool,
}

impl TodoTool {
    pub fn new(allow_parallel: bool) -> Self {
        Self { allow_parallel }
    }

    pub fn execute(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        let parsed: Argument = match serde_json::from_str(&call.arguments) {
            Ok(parsed) => parsed,
            Err(_) => return Ok(invalid_args("arguments are not valid JSON")),
        };
        let items = match validate_input(&parsed) {
            Ok(items) => items,
            Err(error) => return Ok(invalid_args(&error)),
        };
        let mut todos = Vec::with_capacity(items.len());
        let mut counts = [0_usize; STATUSES.len()];
        let mut seen = HashSet::with_capacity(items.len());
        for (content, status) in items {
            let content = content.trim_matches(js_space);
            if content.is_empty() {
                return Ok(execution_failed(
                    "invalid todo: `content` must be a non-empty string",
                ));
            }
            if !seen.insert(content) {
                let literal = serde_json::to_string(content)?;
                return Ok(execution_failed(&format!(
                    "invalid todos: duplicate content {literal}"
                )));
            }
            counts[status] += 1;
            todos.push(Item {
                content,
                status: STATUSES[status],
            });
        }
        let [pending, active, completed] = counts;
        if !self.allow_parallel && active > 1 {
            return Ok(execution_failed(&format!(
                "invalid todos: at most one task may be in_progress (got {active})"
            )));
        }
        let todos = serde_json::to_value(todos)?;
        cancellation.check()?;
        session.write_todos(&call.id, todos, self.allow_parallel)?;
        Ok(ToolReply::text(
            format!(
                "Updated todo list: {pending} pending, {active} in progress, {completed} completed."
            ),
            None,
        ))
    }
}

pub fn definition(mut schema: Value) -> io::Result<ToolDefinition> {
    let description = schema["description"]
        .as_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing todo tool description"))?
        .to_owned();
    Ok(ToolDefinition {
        name: "todo_write".into(),
        description,
        input_schema: schema["parameters"].take(),
    })
}

#[derive(Serialize)]
struct Item<'a> {
    content: &'a str,
    status: &'static str,
}

fn validate_input(input: &Argument) -> Result<Vec<(&str, usize)>, String> {
    let Argument::Object(properties) = input else {
        return Err(r#""arguments" must be an object"#.into());
    };
    let items = match property(properties, "todos") {
        Some(Argument::Array(items)) => items,
        Some(_) => return Err(r#""todos" must be an array"#.into()),
        None => return Err(r#"missing required property "todos""#.into()),
    };
    let mut violations = Vec::new();
    let mut validated = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Argument::Object(fields) = item else {
            violations.push(format!(r#""todos[{index}]" must be an object"#));
            continue;
        };
        let content = property(fields, "content");
        let status = property(fields, "status");
        for (name, value) in [("content", content), ("status", status)] {
            if value.is_none() {
                violations.push(format!(
                    r#"missing required property "todos[{index}].{name}""#
                ));
            }
        }
        let content = match content {
            Some(Argument::Text(text)) => Some(text.as_str()),
            Some(_) => {
                violations.push(format!(r#""todos[{index}].content" must be a string"#));
                None
            }
            None => None,
        };
        let status = match status {
            Some(Argument::Text(text)) => {
                let status = STATUSES.iter().position(|value| value == text);
                if status.is_none() {
                    violations.push(format!(
                        r#""todos[{index}].status" must be one of ["pending","in_progress","completed"]"#
                    ));
                }
                status
            }
            Some(_) => {
                violations.push(format!(r#""todos[{index}].status" must be a string"#));
                None
            }
            None => None,
        };
        for (key, _) in fields
            .iter()
            .filter(|(key, _)| key != "content" && key != "status")
        {
            violations.push(format!(
                r#""todos[{index}].{key}" is not a declared property (additionalProperties: false)"#
            ));
        }
        validated.extend(content.zip(status));
    }
    if violations.is_empty() {
        Ok(validated)
    } else {
        Err(violations.join("; "))
    }
}

fn invalid_args(message: &str) -> ToolReply {
    ToolReply::failure(
        format!("Error: invalid arguments: {message}"),
        "ToolArgsError",
        "INVALID_ARGS",
    )
}

fn execution_failed(message: &str) -> ToolReply {
    ToolReply::failure(
        format!("Error: {message}"),
        "ToolExecutionError",
        "TOOL_EXECUTION_FAILED",
    )
}

fn js_space(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

type Properties = Vec<(String, Argument)>;

#[derive(Deserialize)]
#[serde(untagged)]
enum Argument {
    Object(#[serde(deserialize_with = "object_properties")] Properties),
    Array(Vec<Argument>),
    Text(String),
    Other(IgnoredAny),
}

fn property<'a>(fields: &'a Properties, name: &str) -> Option<&'a Argument> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

// Preserve the same diagnostic order as JavaScript's Object.keys, including duplicate keys.
fn object_properties<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Properties, D::Error> {
    struct Object;
    impl<'de> Visitor<'de> for Object {
        type Value = Properties;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Properties, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, Argument>()? {
                let order = fields.len();
                let field = fields
                    .entry(key)
                    .or_insert((order, Argument::Other(IgnoredAny)));
                field.1 = value;
            }
            let mut fields: Vec<_> = fields.into_iter().collect();
            fields.sort_unstable_by_key(|(key, (order, _))| {
                let index = key
                    .parse::<u32>()
                    .ok()
                    .filter(|index| *index < u32::MAX && index.to_string() == *key);
                (index.unwrap_or(u32::MAX), *order)
            });
            Ok(fields
                .into_iter()
                .map(|(key, (_, value))| (key, value))
                .collect())
        }
    }
    deserializer.deserialize_map(Object)
}
