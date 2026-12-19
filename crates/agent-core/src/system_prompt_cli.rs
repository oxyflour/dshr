use std::borrow::Cow;
use std::collections::HashSet;
use std::io;

use dshr_agent_core::{Cancellation, GoalTool, Model, Session, Tool, new_id};
use dshr_plugin_host::{JOB_TOOLS, WEB_TOOLS, is_mcp_tool, profile::ProfilePlan};
use serde_json::{Value, json};

use crate::workspace_context::working_directory;

const REST: &str = "<unlisted-tools>";
const FILE_TOOLS: [&str; 5] = ["read", "write", "edit", "glob", "grep"];
const OTHER_TOOLS: [&str; 5] = [
    "count_chars",
    "skill",
    "todo_write",
    "working_directory",
    "pwsh",
];

type ToolOrder = Vec<Cow<'static, str>>;

// The identity, file-tool guidance, and runtime snapshot envelope match DSH 0.2.2-rc.5.
const IDENTITY: &str = "You are an AI agent powered by DeepSeek Harness.";
const INITIAL_CONTEXT: &str = "The following information describes your current session:";
const UPDATED_CONTEXT: &str = "The following information describes your current session. It replaces earlier versions of this context, including any retained in conversation summaries.";
const CLEARED_CONTEXT: &str =
    "Current runtime context: none. Earlier runtime-context snapshots no longer apply.";

pub(crate) struct SystemPromptSettings {
    include_identity: bool,
    prefix: String,
    suffix: String,
    tool_order: Option<Vec<String>>,
    directory: bool,
}

impl SystemPromptSettings {
    pub(crate) fn from_profile(plan: Option<&ProfilePlan>) -> io::Result<Option<Self>> {
        let Some(plan) = plan else { return Ok(None) };
        if plan
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == "system-prompt")
            .is_none_or(|entry| entry["disabled"] == true)
        {
            return Ok(None);
        }
        let config = plan.enabled_config("system-prompt", "@deepseek-ai/dsh-system-prompt")?;
        if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
            return Err(invalid("system-prompt requires literal configuration"));
        }
        let flag = |name| -> io::Result<bool> {
            match config.get(name) {
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| invalid(format!("system-prompt.{name} must be boolean"))),
                None => Ok(true),
            }
        };
        let text = |name| -> io::Result<String> {
            match config.get(name) {
                Some(value) => value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid(format!("system-prompt.{name} must be a string"))),
                None => Ok(String::new()),
            }
        };
        // Only the required working-directory section is currently published by the CLI.
        flag("includeRuntimeContext")?;
        let tool_order = config
            .get("toolOrder")
            .map(|order| serde_json::from_value::<Vec<String>>(order.clone()))
            .transpose()
            .map_err(|_| invalid("system-prompt.toolOrder must list tool names"))?;
        if let Some(order) = &tool_order {
            let mut seen = HashSet::new();
            for name in order {
                if !seen.insert(name.as_str()) {
                    return Err(invalid(format!(
                        "duplicate system-prompt.toolOrder entry {name:?}"
                    )));
                }
                if name != REST
                    && !FILE_TOOLS.contains(&name.as_str())
                    && !OTHER_TOOLS.contains(&name.as_str())
                    && !JOB_TOOLS.contains(&name.as_str())
                    && !is_mcp_tool(name)
                    && !crate::team_cli::is_collaboration_tool(name)
                    && !WEB_TOOLS.contains(&name.as_str())
                    && name != crate::plan_cli::EXIT_TOOL
                    && !GoalTool::ALL.iter().any(|tool| tool.name() == name)
                {
                    return Err(invalid(format!(
                        "system-prompt.toolOrder names an unsupported tool {name:?}"
                    )));
                }
            }
            if !seen.contains(REST) {
                return Err(invalid(format!(
                    "system-prompt.toolOrder must contain {REST:?}"
                )));
            }
        }
        let directory = plan
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == "working-directory")
            .is_some_and(|entry| entry["disabled"] != true);
        if directory {
            plan.enabled_config("working-directory", "@deepseek-ai/dsh-working-directory")?;
        }
        Ok(Some(Self {
            include_identity: flag("includeHarnessIdentity")?,
            prefix: text("personaPrefix")?,
            suffix: text("personaSuffix")?,
            tool_order,
            directory,
        }))
    }

    pub(crate) fn render(
        &self,
        model: &dyn Model,
        tools: &[Tool<'_>],
        allow: &dyn Fn(&str) -> bool,
        plan: Option<&str>,
        external_sections: &[&str],
    ) -> io::Result<(String, Option<ToolOrder>)> {
        let mut names = tools
            .iter()
            .map(|tool| tool.definition.name.clone())
            .collect::<Vec<_>>();
        let enabled = |name: &str| names.iter().any(|tool| tool == name) && allow(name);
        let read = enabled("read");
        let edit = enabled("edit");
        let prefix = interpolate(&self.prefix, "deployment:persona-prefix", model)?;
        let suffix = interpolate(&self.suffix, "deployment:persona-suffix", model)?;
        let plan = plan
            .map(|section| interpolate(section, "plan:policy", model))
            .transpose()?;
        let sections = [
            self.include_identity.then_some(IDENTITY),
            Some(prefix.as_str()),
            plan.as_deref(),
            read.then_some("Use the read tool — not shell commands like cat, sed, head, or tail — to inspect text files. Use offset and limit to read a line range or continue a large file."),
            enabled("write").then_some(if edit {
                "Read an existing file before overwriting it with write and prefer edit for targeted changes."
            } else {
                "Read an existing file before overwriting it with write."
            }),
            edit.then_some("Read a file before editing it unless you just created or edited it in this session."),
            enabled("glob").then_some("Use the glob tool — not shell find — to discover files by path pattern."),
            enabled("grep").then_some(if read {
                "Use the grep tool — not shell grep or rg — to search file contents. Use read on a matched file when you need surrounding context."
            } else {
                "Use the grep tool — not shell grep or rg — to search file contents."
            }),
            enabled("pwsh").then_some("Non-zero exits are reported as `[exit code: N]` markers; investigate failures before moving on. On Windows a killed process settles as `[exit code: 1]` without a signal marker; treat a bare exit 1 after an interruption as a termination, not a command failure."),
            (enabled("pwsh") && JOB_TOOLS.iter().any(|name| enabled(name)))
                .then_some("Track the id of each background job. While a job is running, continue independent work or wait with an available job tool. A completion notice may carry the job's output."),
        ];
        let prompt = sections
            .into_iter()
            .flatten()
            .chain(external_sections.iter().copied())
            .chain([suffix.as_str()])
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let order = self.tool_order.as_ref().map(|order| {
            names.sort_unstable();
            let specified: HashSet<_> = order.iter().map(String::as_str).collect();
            let mut sorted = Vec::with_capacity(names.len());
            for item in order {
                if item == REST {
                    sorted.extend(
                        names
                            .iter()
                            .filter(|name| !specified.contains(name.as_ref()))
                            .cloned(),
                    );
                } else if let Ok(position) = names.binary_search_by(|name| name.as_ref().cmp(item))
                {
                    sorted.push(names[position].clone());
                }
            }
            sorted
        });
        Ok((prompt, order))
    }

    pub(crate) fn context(
        &self,
        session: &Session,
        writable_roots: &[std::path::PathBuf],
        cancel: &Cancellation,
    ) -> io::Result<Option<Value>> {
        cancel.check()?;
        let mut sections = Vec::new();
        if self.directory {
            let path = working_directory(session)?;
            sections.push(
                json!({"name":"working-directory:current", "text": format!("Current working directory: {}.", json!(path))}),
            );
        }
        let sandbox_mode = session.sandbox_mode()?;
        if sandbox_mode == dshr_agent_core::SandboxMode::FullAccess {
            sections.push(json!({
                "name": "sandbox:policy",
                "text": "Current DSH file policy: danger-full-access. The DSH file sandbox does not restrict file modifications by available operations."
            }));
        } else if !writable_roots.is_empty()
            && sandbox_mode == dshr_agent_core::SandboxMode::WorkspaceWrite
        {
            let workspace = json!(session.workspace());
            let extra = json!(writable_roots);
            let text = format!(
                "Current DSH file policy: workspace-write. Any available operation enforced by the DSH file sandbox may modify files under the session workspace: {workspace}. Additional writable directories: {extra}. On Windows, these additional grants apply to file tools only, not sandboxed processes."
            );
            sections.push(json!({"name":"sandbox:policy", "text":text}));
        }
        let is_context = |event: &&Value| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "runtime-context"
        };
        let mut surface_changed = false;
        let last = session.events().iter().rev().find(|event| {
            surface_changed |= event.get("surfaceOp").is_some_and(|op| op != "append");
            is_context(event)
        });
        if last.is_none() && sections.is_empty() {
            return Ok(None);
        }
        let retained = if surface_changed && last.is_some() {
            session.visible_events()?.into_iter().rev().find(is_context)
        } else {
            last
        };
        if retained.is_some_and(|event| {
            event["data"]["source"]["form"] == "snapshot"
                && event["data"]["source"]["sections"].as_array() == Some(&sections)
        }) {
            return Ok(None);
        }
        let content = if !sections.is_empty() {
            let intro = if last.is_some() {
                UPDATED_CONTEXT
            } else {
                INITIAL_CONTEXT
            };
            let body = sections
                .iter()
                .filter_map(|section| section["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            format!("{intro}\n\n{body}")
        } else {
            CLEARED_CONTEXT.to_owned()
        };
        cancel.check()?;
        Ok(Some(
            json!({"id":new_id()?, "role":"user", "source":{"kind":"runtime-context", "form":"snapshot", "sections":sections},
            "content":[{"type":"text", "text":format!("<system-reminder>\n{content}\n</system-reminder>")}]}),
        ))
    }
}

pub(crate) fn plan_policy(text: &str, model: &dyn Model) -> io::Result<String> {
    interpolate(text, "plan:policy", model)
}

pub(crate) fn insert_plan_policy(
    profile: &ProfilePlan,
    current: &str,
    policy: &str,
    model: &dyn Model,
) -> io::Result<String> {
    if let Some(settings) = SystemPromptSettings::from_profile(Some(profile))? {
        let persona = interpolate(&settings.prefix, "deployment:persona-prefix", model)?;
        let prefix = [
            settings.include_identity.then_some(IDENTITY),
            Some(persona.as_str()),
        ]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        if !prefix.is_empty() {
            if current == prefix {
                return Ok(format!("{prefix}\n\n{policy}"));
            }
            if let Some(rest) = current
                .strip_prefix(&prefix)
                .and_then(|rest| rest.strip_prefix("\n\n"))
            {
                return Ok(format!("{prefix}\n\n{policy}\n\n{rest}"));
            }
        }
    }
    Ok(format!("{policy}\n\n{current}"))
}

fn interpolate(text: &str, section: &str, model: &dyn Model) -> io::Result<String> {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((prefix, after)) = rest.split_once("{{") {
        output.push_str(prefix);
        let Some((name, suffix)) = after.split_once("}}") else {
            output.push_str("{{");
            output.push_str(after);
            return Ok(output);
        };
        let mut bytes = name.bytes();
        if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
            || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        {
            return Err(invalid(format!(
                "malformed prompt variable reference in section {section:?}"
            )));
        }
        output.push_str(match name {
            "provider" => model.provider(),
            "model" => model.name(),
            _ => return Err(invalid(format!("unknown prompt variable \"{{{{{name}}}}}\" in section {section:?}; registered variables: provider, model"))),
        });
        rest = suffix;
    }
    output.push_str(rest);
    Ok(output)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
