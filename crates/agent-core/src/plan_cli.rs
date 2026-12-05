use std::io;
use std::path::Path;

use dshr_agent_core::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::{Value, json};

pub(crate) const EXIT_TOOL: &str = "exit_plan_mode";

pub(crate) struct PlanSettings {
    pub(crate) section: String,
    questions: bool,
}

impl PlanSettings {
    pub(crate) fn from_profile(profile: Option<&ProfilePlan>) -> io::Result<Self> {
        let profile =
            profile.ok_or_else(|| invalid("plan mode requires an explicit DSH profile"))?;
        let config = profile.enabled_config("plan-mode", "@deepseek-ai/dsh-plan-mode")?;
        let section = config["section"]
            .as_str()
            .filter(|section| {
                !section
                    .trim_matches(|ch: char| {
                        ch == '\u{feff}' || (ch.is_whitespace() && ch != '\u{85}')
                    })
                    .is_empty()
            })
            .filter(|_| config.as_object().is_some_and(|config| config.len() == 1))
            .ok_or_else(|| invalid("plan-mode expects a non-empty literal section"))?;
        let questions = profile
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == "user-questions")
            .is_some_and(|entry| entry["disabled"] != true);
        if questions {
            let config =
                profile.enabled_config("user-questions", "@deepseek-ai/dsh-user-questions")?;
            if !config.is_null() && config.as_object().is_none_or(|config| !config.is_empty()) {
                return Err(invalid("standard user-questions expects an empty config"));
            }
        }
        Ok(Self {
            section: section.to_owned(),
            questions,
        })
    }

    pub(crate) fn request(&self, session: &Session) -> Value {
        json!({"sessionId":session.id(), "section":self.section, "questions":self.questions,
            "planHistory":session.plan_history()})
    }

    pub(crate) fn review(
        &self,
        installation: &Path,
        home: Option<&Path>,
        session: &Session,
        call: &ToolCall,
        signal: &Cancellation,
    ) -> io::Result<ToolReply> {
        let mut request = self.request(session);
        request["planReview"] = json!({"id":call.id, "arguments":call.arguments});
        let result = execute(installation, home, request, signal)?;
        crate::plugins_cli::decode_tool_reply(result, EXIT_TOOL)
    }
}

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: EXIT_TOOL.into(),
        description: "Use only in plan mode. Present your plan for the user's review and, on approval, leave plan mode. The user may approve (carry out the plan from your next step) or keep planning — their feedback comes back in the tool result; revise and present again.".into(),
        input_schema: json!({"type":"object", "properties":{"plan":{"type":"string",
            "description":"The complete plan, as markdown, starting with a # heading that names it."}}, "required":["plan"]}),
    }
}

pub(crate) fn merge_foreign_prompt(
    session: &Session,
    profile: &ProfilePlan,
    model: &dyn dshr_agent_core::Model,
    active: bool,
) -> io::Result<Option<String>> {
    let Some(current) = session.foreign_system_prompt()? else {
        return Ok(None);
    };
    let Some(section) = profile
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "plan-mode" && entry["name"] == "@deepseek-ai/dsh-plan-mode")
        .and_then(|entry| entry["config"]["section"].as_str())
        .filter(|section| !section.is_empty())
    else {
        return Ok(None);
    };
    let section = crate::system_prompt_cli::plan_policy(section, model)?;
    match active {
        true if plan_sections(current, &section).next().is_none() => {
            crate::system_prompt_cli::insert_plan_policy(profile, current, &section, model)
                .map(Some)
        }
        false => Ok(without_plan_section(current, &section)),
        _ => Ok(None),
    }
}

fn plan_sections<'a>(current: &'a str, section: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
    current.match_indices(section).filter(move |(index, text)| {
        let after = index + text.len();
        (*index == 0 || current[..*index].ends_with("\n\n"))
            && (after == current.len() || current[after..].starts_with("\n\n"))
    })
}

pub(crate) fn without_plan_section(current: &str, section: &str) -> Option<String> {
    let mut matches = plan_sections(current, section);
    let (index, text) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let before = current[..index].trim_end_matches('\n');
    let after = current[index + text.len()..].trim_start_matches('\n');
    Some(
        [before, after]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

pub(crate) fn execute(
    installation: &Path,
    home: Option<&Path>,
    request: Value,
    signal: &Cancellation,
) -> io::Result<Value> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::select! {
            biased;
            () = signal.cancelled() => Err(io::ErrorKind::Interrupted.into()),
            result = dshr_plugin_host::execute_human_command(installation, home, request) => result,
        }
    })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
