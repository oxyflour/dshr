use std::{collections::HashSet, io, path::Path};

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::interactive_connection::InteractiveConnection;
use crate::model_cli::Selection;
use crate::{
    Cancellation, ChildModelRoute, DeepSeekModel, Model, ReasoningEffort, Session, ToolCall,
    ToolDefinition, ToolReply, invalid,
};

pub(crate) const DISCOVERY_TOOL: &str = "list_subagent_models";
pub(crate) const POLICY_EVENT: &str = "subagent/model-selection-policy";

#[derive(Default)]
pub(crate) struct ChildModelPolicy(Option<Vec<ChildModelRoute>>);

impl ChildModelPolicy {
    pub(crate) fn load(
        session: &mut Session,
        preference: Option<&[ChildModelRoute]>,
        signal: &Cancellation,
    ) -> io::Result<(Self, Option<Value>)> {
        if let Some(event) = session
            .events()
            .iter()
            .find(|event| event["type"] == POLICY_EVENT)
        {
            let routes: Vec<ChildModelRoute> =
                serde_json::from_value(event["data"]["allowedModels"].clone())?;
            validate_routes(&routes)?;
            return Ok((Self(Some(routes)), None));
        }
        if let Some(routes) = preference
            && session.header()["origin"] != "subagent"
            && session.header()["isSeeded"] != true
            && !session.events().iter().any(|event| {
                matches!(
                    event["type"].as_str(),
                    Some("turn/start" | "session/end-seed")
                )
            })
        {
            signal.check()?;
            validate_routes(routes)?;
            let committed = session.commit(vec![
                json!({"type":POLICY_EVENT,"data":{"allowedModels":routes}}),
            ])?;
            return Ok((Self(Some(routes.to_vec())), committed.first().cloned()));
        }
        Ok((Self::default(), None))
    }

    pub(crate) fn routes(&self) -> Option<&[ChildModelRoute]> {
        self.0.as_deref()
    }

    fn allows(&self, parent: &dyn Model, provider: &str, model: &str) -> bool {
        match &self.0 {
            Some(routes) => routes
                .iter()
                .any(|route| route.provider == provider && route.model == model),
            None => provider == parent.provider() && model == parent.name(),
        }
    }

    #[allow(clippy::result_large_err)]
    pub(crate) fn select(
        &self,
        [provider, model, effort]: [Option<&str>; 3],
        enabled: bool,
        parent: &dyn Model,
    ) -> Result<Option<(String, Option<ReasoningEffort>)>, ToolReply> {
        if provider.is_none() && model.is_none() && effort.is_none() {
            return Ok(None);
        }
        if !enabled {
            return Err(bad_arguments(
                "child model selection is disabled for this tool instance",
            ));
        }
        let (Some(provider), Some(model)) = (provider, model) else {
            return Err(bad_arguments(
                "child LLM provider and model must be supplied together",
            ));
        };
        if provider.is_empty() || model.is_empty() || effort == Some("") {
            return Err(bad_arguments("child LLM values must be non-empty"));
        }
        if !self.allows(parent, provider, model) {
            return Err(self.denied(provider, model));
        }
        if provider != DeepSeekModel::PROVIDER {
            return Err(unavailable(format!(
                "LLM provider {provider:?} is unavailable in Rust Desktop"
            )));
        }
        let effort = effort
            .map(ReasoningEffort::parse)
            .transpose()
            .map_err(|error| bad_arguments(&error.to_string()))?;
        Ok(Some((model.to_owned(), effort)))
    }

    fn denied(&self, provider: &str, model: &str) -> ToolReply {
        let hint = if self.0.is_none() {
            "; without a recorded model-selection policy, explicit selection is limited to the parent route"
        } else {
            ""
        };
        ToolReply::failure(
            format!("child LLM route \"{provider}/{model}\" is not allowed for this Session{hint}"),
            "SubagentError",
            "MODEL_NOT_ALLOWED",
        )
    }

    pub(crate) fn discover(
        &self,
        parent: &dyn Model,
        call: &ToolCall,
        managed_home: Option<&Path>,
        signal: &Cancellation,
    ) -> io::Result<ToolReply> {
        signal.check()?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Query {
            #[serde(default, deserialize_with = "present_string")]
            provider: Option<String>,
            #[serde(default, deserialize_with = "present_string")]
            model: Option<String>,
        }
        let Ok(query) = serde_json::from_str::<Query>(&call.arguments) else {
            return Ok(bad_arguments(
                "expected optional provider and model strings",
            ));
        };
        let provider_allowed = self.0.as_ref().map_or_else(
            || parent.provider() == DeepSeekModel::PROVIDER,
            |routes| {
                routes
                    .iter()
                    .any(|route| route.provider == DeepSeekModel::PROVIDER)
            },
        );
        let Some(provider) = query.provider.as_deref() else {
            return Ok(if query.model.is_some() {
                bad_arguments("model requires provider")
            } else {
                let text = if provider_allowed {
                    "deepseek-official — DeepSeek"
                } else {
                    "(no LLM providers)"
                };
                ToolReply::text(text.into(), None)
            });
        };
        if provider.is_empty() || query.model.as_deref() == Some("") {
            return Ok(bad_arguments("provider and model must be non-empty"));
        }
        if provider != DeepSeekModel::PROVIDER || !provider_allowed {
            return Ok(ToolReply::failure(
                format!("LLM provider {provider:?} is not available for this Session"),
                "SubagentError",
                "MODEL_UNAVAILABLE",
            ));
        }
        let connection = match managed_home.map(InteractiveConnection::open).transpose() {
            Ok(connection) => connection,
            Err(error) => return Ok(unavailable(error.to_string())),
        };
        let adapter = connection.as_ref().map(|connection| &connection.adapter);
        let listed = adapter
            .and_then(|adapter| adapter.get("models"))
            .and_then(Value::as_array);
        let catalog: Vec<_> = match listed {
            Some(models) => models
                .iter()
                .filter_map(|entry| {
                    let id = entry["id"].as_str()?;
                    Some((
                        id,
                        entry["name"].as_str().unwrap_or(id),
                        entry["description"].as_str(),
                    ))
                })
                .collect(),
            None => DeepSeekModel::BUILTIN_MODELS
                .into_iter()
                .map(|(id, name)| (id, name, None))
                .collect(),
        };
        let model_line = |id: &str| {
            let (_, name, description) = catalog
                .iter()
                .copied()
                .find(|(model, _, _)| *model == id)
                .unwrap_or((id, id, None));
            match description {
                Some(description) => format!("{provider}/{id} — {name}: {description}"),
                None => format!("{provider}/{id} — {name}"),
            }
        };
        let Some(model) = query.model.as_deref() else {
            let lines = if self.0.is_none() {
                model_line(parent.name())
            } else {
                catalog
                    .iter()
                    .filter(|(id, _, _)| self.allows(parent, provider, id))
                    .map(|(id, _, _)| model_line(id))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            return Ok(ToolReply::text(
                if lines.is_empty() {
                    format!("(no advertised models for {provider})")
                } else {
                    lines
                },
                None,
            ));
        };
        if !self.allows(parent, provider, model) {
            return Ok(self.denied(provider, model));
        }
        let selection =
            match Selection::for_interactive(Some(model.into()), None, &[], None, adapter) {
                Ok(selection) => selection,
                Err(error) => return Ok(unavailable(error.to_string())),
            };
        let efforts = [
            (ReasoningEffort::Off, "Off"),
            (ReasoningEffort::Low, "Low"),
            (ReasoningEffort::High, "High"),
            (ReasoningEffort::Max, "Max"),
        ];
        let thinking_disabled = adapter.is_some_and(|adapter| adapter["thinking"] == "disabled");
        let efforts = efforts
            .into_iter()
            .filter(|(effort, _)| !thinking_disabled || *effort == ReasoningEffort::Off)
            .map(|(effort, name)| {
                let default = if effort == selection.effort {
                    " (default)"
                } else {
                    ""
                };
                format!("{}{default} — {name}", effort.name())
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolReply::text(
            format!("{}\nReasoning efforts:\n{efforts}", model_line(model)),
            None,
        ))
    }
}

fn validate_routes(routes: &[ChildModelRoute]) -> io::Result<()> {
    let mut seen = HashSet::new();
    if routes.is_empty()
        || routes
            .iter()
            .any(|route| route.provider.is_empty() || route.model.is_empty() || !seen.insert(route))
    {
        return Err(invalid("invalid subagent model-selection policy"));
    }
    Ok(())
}

pub(crate) fn present_string<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

pub(crate) fn bad_arguments(text: &str) -> ToolReply {
    ToolReply::failure(text.into(), "ToolArgsError", "INVALID_ARGS")
}

pub(crate) fn unavailable(text: String) -> ToolReply {
    ToolReply::failure(text, "SubagentError", "MODEL_UNAVAILABLE")
}

pub(crate) fn discovery_definition() -> ToolDefinition {
    ToolDefinition {
        name: DISCOVERY_TOOL.into(),
        description: "Inspect authorized child routes. Omit arguments to list providers. Supply provider for its models, or provider and model for reasoning efforts.".into(),
        input_schema: json!({"type":"object","properties":{
            "provider":{"type":"string","description":"Registered LLM provider id."},
            "model":{"type":"string","description":"Exact model id; requires provider."}
        },"additionalProperties":false}),
    }
}
