use std::collections::HashSet;
use std::io;

use dshr_agent_core::{
    DeepSeekModel, DeepSeekRequestOptions, ReasoningEffort, SessionModel, ToolUpdate,
};
use dshr_plugin_host::profile::{ProfilePlan, deepseek_api_key_env};
use serde_json::Value;

pub(crate) struct Selection {
    pub model: String,
    pub effort: ReasoningEffort,
    pub request: DeepSeekRequestOptions,
    pub api_key_env: String,
    pub base_url: Option<String>,
}

impl Selection {
    pub(crate) fn for_interactive(
        explicit_model: Option<String>,
        explicit_effort: Option<ReasoningEffort>,
        events: &[Value],
        default_model: Option<&SessionModel>,
        adapter: Option<&Value>,
    ) -> io::Result<Self> {
        let (model, effort) = if let Some(explicit) = explicit_model {
            (explicit, explicit_effort)
        } else {
            let route = recorded_selection(events).or_else(|| {
                default_model.map(|model| {
                    [
                        Some(model.provider.as_str()),
                        Some(model.model.as_str()),
                        model.reasoning_effort.as_deref(),
                    ]
                })
            });
            match route {
                Some([Some(DeepSeekModel::PROVIDER), Some(model), effort]) => (
                    model.to_owned(),
                    explicit_effort.or(effort.map(ReasoningEffort::parse).transpose()?),
                ),
                Some([Some(_), Some(_), _]) => {
                    return Err(invalid(
                        "当前会话的模型提供方尚未接入。请从模型菜单选择 DeepSeek 模型。",
                    ));
                }
                _ => (DeepSeekModel::DEFAULT_MODEL.to_owned(), explicit_effort),
            }
        };
        if let Some(adapter) = adapter.filter(|adapter| !adapter.is_null()) {
            return Self::for_adapter(adapter, model, effort);
        }
        let mut selected = Self::resolve(None, Some(model), effort, events)?;
        if selected.request.uses_default_effort {
            selected.effort = DeepSeekModel::INTERACTIVE_DEFAULT_EFFORT;
        }
        Ok(selected)
    }

    pub(crate) fn resolve(
        profile: Option<&ProfilePlan>,
        explicit_model: Option<String>,
        explicit_effort: Option<ReasoningEffort>,
        events: &[Value],
    ) -> io::Result<Self> {
        let Some(profile) = profile else {
            let model = explicit_model.unwrap_or_else(|| DeepSeekModel::DEFAULT_MODEL.into());
            let mut request = DeepSeekRequestOptions::for_model(&model);
            request.uses_default_effort = explicit_effort.is_none();
            return Ok(Self {
                model,
                effort: explicit_effort.unwrap_or(ReasoningEffort::Off),
                request,
                api_key_env: "DEEPSEEK_API_KEY".into(),
                base_url: None,
            });
        };
        let adapter = deepseek_adapter(profile)?;
        let defaults = profile
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == "agent-default-model");
        let defaults = if defaults.is_some_and(|entry| entry["disabled"] != true) {
            let config = profile.enabled_config(
                "agent-default-model",
                "@deepseek-ai/dsh-agent-default-model",
            )?;
            let provider = required_string(config, "provider")?;
            let model = required_string(config, "model")?;
            if explicit_model.is_none() && provider != "deepseek-official" {
                return Err(invalid(format!(
                    "unsupported agent-default-model provider {provider:?}"
                )));
            }
            Some((provider, model, effort_of(config)?))
        } else {
            None
        };
        let model = explicit_model.unwrap_or_else(|| {
            defaults
                .map_or(DeepSeekModel::DEFAULT_MODEL, |(_, model, _)| model)
                .to_owned()
        });
        let model_effort = defaults
            .filter(|(provider, default_model, _)| {
                *provider == "deepseek-official" && *default_model == model
            })
            .and_then(|(_, _, effort)| effort);
        let mut chosen = explicit_effort.or(model_effort);
        if chosen.is_none() {
            chosen = restored_effort(events, &model)?;
        }
        Self::for_adapter(adapter, model, chosen)
    }

    /// Changing the workflow model clears the parent's route-owned effort.
    /// The selected adapter supplies its defaults, independently of the CLI model picker.
    pub(crate) fn for_workflow_model(
        profile: Option<&ProfilePlan>,
        model: String,
    ) -> io::Result<Self> {
        match profile {
            Some(profile) => Self::for_adapter(deepseek_adapter(profile)?, model, None),
            None => Self::resolve(None, Some(model), None, &[]),
        }
    }

    fn for_adapter(
        adapter: &Value,
        model: String,
        chosen: Option<ReasoningEffort>,
    ) -> io::Result<Self> {
        let api_key_env = deepseek_api_key_env(adapter)?;
        let base_url = configured_base_url(adapter)?.map(str::to_owned);
        let adapter_effort = effort_of(adapter)?;
        let disabled = match adapter.get("thinking").map(Value::as_str) {
            None | Some(Some("enabled")) => false,
            Some(Some("disabled")) => true,
            _ => return Err(invalid("llm-deepseek thinking must be enabled or disabled")),
        };
        if disabled
            && [chosen, adapter_effort]
                .into_iter()
                .flatten()
                .any(|effort| effort != ReasoningEffort::Off)
        {
            return Err(invalid(
                "llm-deepseek disables thinking and only supports reasoning effort off",
            ));
        }
        let adapter_default = if disabled {
            ReasoningEffort::Off
        } else {
            ReasoningEffort::High
        };
        let effort = chosen.or(adapter_effort).unwrap_or(adapter_default);
        let request = route_options(adapter, &model, chosen.is_none())?;
        Ok(Self {
            model,
            effort,
            request,
            api_key_env: api_key_env.into(),
            base_url,
        })
    }
}

fn deepseek_adapter(profile: &ProfilePlan) -> io::Result<&Value> {
    let adapter =
        profile.enabled_config("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key")?;
    if !adapter.is_null() && (!adapter.is_object() || adapter.get("__jsExpr").is_some()) {
        return Err(invalid("llm-deepseek requires literal configuration"));
    }
    Ok(adapter)
}

pub(crate) fn configured_base_url(adapter: &Value) -> io::Result<Option<&str>> {
    adapter
        .get("baseURL")
        .map(|value| {
            value
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| invalid("llm-deepseek.baseURL must be a non-blank literal string"))
        })
        .transpose()
}

fn route_options(
    adapter: &Value,
    model: &str,
    uses_default_effort: bool,
) -> io::Result<DeepSeekRequestOptions> {
    let mut request = DeepSeekRequestOptions::for_model(model);
    let context_default = positive(adapter, "defaultContextWindow")?.unwrap_or(1_000_000);
    request.uses_default_effort = uses_default_effort;
    request.max_tokens = positive(adapter, "maxTokens")?.unwrap_or(256_000);
    if !matches!(model, "deepseek-flash" | "deepseek-v4-pro") {
        request.context_window = context_default;
    }
    if let Some(catalog) = adapter.get("models") {
        let models = catalog
            .as_array()
            .ok_or_else(|| invalid("llm-deepseek.models must be an array"))?;
        request.context_window = context_default;
        request.system_prompt_in_history = false;
        request.tool_update = ToolUpdate::LeadingOnly;
        let mut seen = HashSet::new();
        for entry in models {
            let id = required_string(entry, "id")?;
            if !seen.insert(id) {
                return Err(invalid(format!("duplicate llm-deepseek model id {id:?}")));
            }
            if id != model {
                continue;
            }
            request.context_window = positive(entry, "contextWindow")?.unwrap_or(context_default);
            request.max_tokens = positive(entry, "maxTokens")?.unwrap_or(request.max_tokens);
            request.system_prompt_in_history =
                match entry.get("systemPromptUpdate").map(Value::as_str) {
                    None => false,
                    Some(Some("in-history")) => true,
                    _ => {
                        return Err(invalid(
                            "llm-deepseek model systemPromptUpdate must be in-history when present",
                        ));
                    }
                };
            request.tool_update = match entry.get("toolUpdate").map(Value::as_str) {
                None => ToolUpdate::LeadingOnly,
                Some(Some("addition-only")) => ToolUpdate::AdditionOnly,
                Some(Some("in-history")) => ToolUpdate::InHistory,
                _ => {
                    return Err(invalid(
                        "llm-deepseek model toolUpdate must be addition-only or in-history when present",
                    ));
                }
            };
        }
    }
    Ok(request)
}

fn header_selection(event: &Value) -> [Option<&str>; 3] {
    let header = &event["data"]["header"];
    let config = &header["config"];
    [
        config["provider"].as_str(),
        config["model"].as_str(),
        if header["adapterDefaults"]["reasoningEffort"] == true {
            None
        } else {
            config["reasoningEffort"].as_str()
        },
    ]
}

pub(crate) fn recorded_selection(events: &[Value]) -> Option<[Option<&str>; 3]> {
    let pending = events
        .iter()
        .rposition(|event| event["type"] == "model/selection")
        .and_then(|index| {
            let data = &events[index]["data"];
            let selected = [
                data["provider"].as_str(),
                data["model"].as_str(),
                data["reasoningEffort"].as_str(),
            ];
            let settled = events[index + 1..].iter().any(|event| {
                event["type"] == "request/header" && header_selection(event) == selected
            });
            (!settled).then_some(selected)
        });
    pending.or_else(|| last_used_selection(events))
}

pub(crate) fn last_used_selection(events: &[Value]) -> Option<[Option<&str>; 3]> {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .map(header_selection)
}

fn restored_effort(events: &[Value], model: &str) -> io::Result<Option<ReasoningEffort>> {
    let Some([Some(DeepSeekModel::PROVIDER), Some(previous), effort]) = recorded_selection(events)
    else {
        return Ok(None);
    };
    if previous != model {
        return Ok(None);
    }
    effort.map(ReasoningEffort::parse).transpose()
}

fn required_string<'a>(data: &'a Value, key: &str) -> io::Result<&'a str> {
    data[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid(format!("model configuration requires a non-blank {key}")))
}

fn effort_of(data: &Value) -> io::Result<Option<ReasoningEffort>> {
    data.get("reasoningEffort")
        .map(|value| {
            ReasoningEffort::parse(
                value
                    .as_str()
                    .ok_or_else(|| invalid("reasoningEffort must be a string"))?,
            )
        })
        .transpose()
}

fn positive(data: &Value, key: &str) -> io::Result<Option<u64>> {
    data.get(key)
        .map(|value| {
            value
                .as_u64()
                .filter(|value| (1..(1 << 53)).contains(value))
                .ok_or_else(|| {
                    invalid(format!(
                        "model configuration {key} must be a positive safe integer"
                    ))
                })
        })
        .transpose()
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn desktop_follows_high_by_default_and_restores_an_explicit_off() -> io::Result<()> {
        let default = Selection::for_interactive(None, None, &[], None, None)?;
        assert_eq!(default.model, "deepseek-flash");
        assert_eq!(default.effort, ReasoningEffort::High);
        assert!(default.request.uses_default_effort);

        let selected = json!({"type": "model/selection", "data": {
            "provider": "deepseek-official", "model": "deepseek-v4-pro", "reasoningEffort": "off"
        }});
        let preferred = SessionModel::native("deepseek-flash", Some(ReasoningEffort::Low))?;
        let new = Selection::for_interactive(None, None, &[], Some(&preferred), None)?;
        assert_eq!(new.effort, ReasoningEffort::Low);
        let restored = Selection::for_interactive(None, None, &[selected], Some(&preferred), None)?;
        assert_eq!(restored.model, "deepseek-v4-pro");
        assert_eq!(restored.effort, ReasoningEffort::Off);
        assert!(!restored.request.uses_default_effort);
        assert_eq!(
            Selection::resolve(None, None, None, &[])?.effort,
            ReasoningEffort::Off
        );
        Ok(())
    }
}
