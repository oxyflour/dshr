use std::env;
use std::io;
use std::path::Path;

use crate::model_retry::RequestFailure;
use crate::{
    Cancellation, Model, ModelBlock, ModelDelta, ModelFinish, ModelInput, ModelOutput,
    ModelRequestMetadata, ReasoningEffort, TextKind, TokenUsage, ToolCall, ToolUpdate,
};
use dshr_plugin_host::CompatModelWorker;
use dshr_plugin_host::profile::ProfilePlan;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct CompatRoute<'a> {
    provider: &'a str,
    model: &'a str,
    config: &'a Value,
    credentials: Option<&'a Value>,
    account: Option<Value>,
    effort: Option<&'a str>,
}

impl<'a> CompatRoute<'a> {
    pub fn from_profile(plan: &'a ProfilePlan) -> io::Result<Option<Self>> {
        let entry = |id: &str| plan.entries.iter().rev().find(|entry| entry["id"] == id);
        let Some(default) =
            entry("agent-default-model").filter(|default| default["disabled"] != true)
        else {
            return Ok(None);
        };
        let Some(provider) = default["config"]["provider"]
            .as_str()
            .filter(|name| *name != "deepseek-official")
        else {
            return Ok(None);
        };
        let pi_config = entry("llm-pi-ai").and_then(|pi| pi["config"]["providers"].get(provider));
        let account_route = provider == "deepseek-account"
            && (entry("llm-deepseek-account").is_none_or(|adapter| adapter["disabled"] != true)
                || pi_config.is_none());
        if !account_route && pi_config.is_none() {
            return Ok(None);
        }
        let default = plan.enabled_config(
            "agent-default-model",
            "@deepseek-ai/dsh-agent-default-model",
        )?;
        let model = default["model"]
            .as_str()
            .filter(|model| !model.is_empty())
            .ok_or_else(|| invalid("agent-default-model.model requires a model ID"))?;
        let effort = default
            .get("reasoningEffort")
            .map(|effort| {
                effort
                    .as_str()
                    .filter(|effort| !effort.is_empty())
                    .ok_or_else(|| {
                        invalid("agent-default-model.reasoningEffort requires a provider effort ID")
                    })
            })
            .transpose()?;
        plan.enabled_config("llm", "@deepseek-ai/dsh-llm")?;
        let (config, credentials, account) = if account_route {
            let adapter = plan.enabled_config(
                "llm-deepseek-account",
                "@deepseek-ai/dsh-llm-deepseek-account",
            )?;
            let credentials =
                plan.enabled_config("credentials", "@deepseek-ai/dsh-credentials-local")?;
            let authorization =
                plan.enabled_config("authorization", "@deepseek-ai/dsh-authorization")?;
            let mut account = plan
                .enabled_config("deepseek-account", "@deepseek-ai/dsh-deepseek-account")?
                .clone();
            // Resolve the pinned bundle's platform expression without evaluating profile JavaScript.
            if account["desktopPlatform"]["__jsExpr"]
                == "ctx.get('profileContext')?.name === 'desktop' && ['darwin', 'win32'].includes(process.platform) ? process.platform : null"
            {
                account["desktopPlatform"] = if plan.profile == "desktop" {
                    json!("win32")
                } else {
                    Value::Null
                };
            }
            (
                adapter,
                Some(credentials),
                Some(json!({"authorization": authorization, "config": account})),
            )
        } else {
            let pi = plan.enabled_config("llm-pi-ai", "@deepseek-ai/dsh-llm-pi-ai")?;
            let credentials = entry("credentials")
                .filter(|entry| entry["disabled"] != true)
                .map(|_| plan.enabled_config("credentials", "@deepseek-ai/dsh-credentials-local"))
                .transpose()?;
            (&pi["providers"][provider], credentials, None)
        };
        if [Some(config), credentials, account.as_ref()]
            .into_iter()
            .flatten()
            .any(has_expression)
        {
            return Err(invalid(
                "the compatibility model requires literal plugin configuration",
            ));
        }
        Ok(Some(Self {
            provider,
            model,
            config,
            credentials,
            account,
            effort,
        }))
    }

    pub fn open(
        self,
        installation: &Path,
        home: Option<&Path>,
        effort: Option<ReasoningEffort>,
    ) -> io::Result<impl Model + use<>> {
        let key = (self.account.is_none())
            .then(|| self.config.get("apiKeyEnv"))
            .flatten()
            .map(|reference| {
                reference
                    .as_str()
                    .filter(|name| !name.is_empty() && !name.contains(['\0', '=']))
                    .ok_or_else(|| invalid("llm-pi-ai apiKeyEnv requires a credential name"))
            })
            .transpose()?
            .and_then(env::var_os);
        let credentials = self.credentials.map(|config| {
            if config.is_null() {
                json!({})
            } else {
                config.clone()
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let worker = runtime.block_on(CompatModelWorker::open(installation, home, key.as_deref(), json!({
            "provider": self.provider, "model": self.model, "profile": self.config, "credentials": credentials,
            "account": self.account,
        })))?;
        let info = runtime.block_on(worker.metadata());
        let result = info.and_then(|info| {
            let context_window = info["contextWindow"]
                .as_u64()
                .filter(|value| *value > 0)
                .ok_or_else(|| invalid("locked model provider did not supply a context window"))?;
            let selected = effort.map(ReasoningEffort::name).or(self.effort);
            if let Some(effort) = selected
                && !info["reasoning"]["efforts"]
                    .as_array()
                    .is_some_and(|levels| levels.iter().any(|level| level["id"] == effort))
            {
                return Err(invalid(
                    "selected reasoning effort is unavailable on this model",
                ));
            }
            let effort = selected
                .or(info["reasoning"]["defaultEffort"].as_str())
                .map(str::to_owned);
            Ok(ModelRequestMetadata {
                reasoning_effort: effort.map(Into::into),
                uses_default_effort: selected.is_none(),
                max_tokens: info["defaultMaxTokens"].as_u64(),
                context_window,
                system_prompt_in_history: info["systemPromptUpdate"] == "in-history",
                tool_update: ToolUpdate::LeadingOnly,
            })
        });
        match result {
            Ok(metadata) => Ok(CompatModel {
                runtime,
                worker,
                metadata,
                provider: self.provider.into(),
                model: self.model.into(),
            }),
            Err(error) => {
                runtime.block_on(worker.close());
                Err(error)
            }
        }
    }
}

struct CompatModel {
    runtime: tokio::runtime::Runtime,
    worker: CompatModelWorker,
    metadata: ModelRequestMetadata,
    provider: String,
    model: String,
}

impl Drop for CompatModel {
    fn drop(&mut self) {
        self.runtime.block_on(self.worker.close());
    }
}

impl Model for CompatModel {
    fn provider(&self) -> &str {
        &self.provider
    }
    fn name(&self) -> &str {
        &self.model
    }
    fn request_metadata(&self) -> Option<ModelRequestMetadata> {
        Some(self.metadata.clone())
    }

    fn stream(
        &mut self,
        input: ModelInput<'_>,
        cancel: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        cancel.check()?;
        let events = input.visible_events()?;
        let messages: Vec<_> = events
            .into_iter()
            .filter_map(|event| match event["type"].as_str() {
                Some("user/message") => Some(&event["data"]),
                Some(
                    "assistant/message" | "tool/result" | "system/message" | "developer/message",
                ) => {
                    let message = &event["data"]["message"];
                    (!message["content"].as_array().is_none_or(Vec::is_empty)).then_some(message)
                }
                _ => None,
            })
            .collect();
        let tools: Vec<_> = input
            .tools
            .iter()
            .map(|tool| {
                json!({"name":tool.name,
            "description":tool.description, "parameters":tool.input_schema})
            })
            .collect();
        let args = json!({"messages": messages, "tools": tools,
            "sessionId": input.session_header.and_then(|head| head["id"].as_str()),
            "reasoningEffort": self.metadata.reasoning_effort.as_deref(),
            "maxTokens": self.metadata.max_tokens,
        });
        let response = self.runtime.block_on(async {
            let (send, mut deltas) = tokio::sync::mpsc::unbounded_channel();
            let mut receive = |operation: &str, delta: Value| {
                if operation != "model/delta" {
                    return Err(invalid("invalid model callback"));
                }
                send.send(serde_json::from_value::<Delta>(delta)?)
                    .map_err(|_| invalid("model delta has no consumer"))?;
                Ok(Value::Null)
            };
            let request = self.worker.stream(args, &mut receive);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => { cancel.check()?; }
                    Some(delta) = deltas.recv() => delta.emit(emit)?,
                    result = &mut request => {
                        while let Ok(delta) = deltas.try_recv() { delta.emit(emit)?; }
                        break result;
                    }
                }
            }
        })?;
        settle(response)
    }
}

#[derive(Deserialize)]
#[doc(hidden)]
pub struct Delta {
    index: usize,
    #[serde(rename = "type")]
    kind: DeltaKind,
    text: String,
}

impl Delta {
    pub fn emit(self, emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>) -> io::Result<()> {
        let kind = match self.kind {
            DeltaKind::Text => TextKind::Text,
            DeltaKind::Reasoning => TextKind::Reasoning,
        };
        emit(ModelDelta {
            index: self.index,
            kind,
            text: &self.text,
        })
    }
}

#[derive(Deserialize)]
enum DeltaKind {
    #[serde(rename = "text-delta")]
    Text,
    #[serde(rename = "reasoning-delta")]
    Reasoning,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Block {
    Text {
        index: usize,
    },
    Reasoning {
        index: usize,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
}

#[doc(hidden)]
pub fn settle(mut response: Value) -> io::Result<ModelOutput> {
    let finish = match response["finish"].as_str() {
        Some("stop") => ModelFinish::Stop,
        Some("tool-calls") => ModelFinish::ToolCalls,
        Some("max-tokens") => ModelFinish::MaxTokens,
        Some("aborted") => {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "compatibility model stream aborted",
            ));
        }
        Some("error") => {
            let code = response["code"].as_str().unwrap_or("PROVIDER_FAILED");
            let status = response["status"]
                .as_u64()
                .and_then(|status| u32::try_from(status).ok());
            return Err(RequestFailure::compatibility(code, status));
        }
        _ => {
            return Err(invalid(
                "locked model worker returned an invalid finish reason",
            ));
        }
    };
    let blocks = serde_json::from_value::<Vec<Block>>(response["blocks"].take())?
        .into_iter()
        .map(|block| match block {
            Block::Text { index } => ModelBlock::Text {
                index,
                kind: TextKind::Text,
            },
            Block::Reasoning { index } => ModelBlock::Text {
                index,
                kind: TextKind::Reasoning,
            },
            Block::ToolCall {
                id,
                name,
                arguments,
            } => ModelBlock::Tool(ToolCall {
                id,
                name,
                arguments,
            }),
        })
        .collect();
    let usage: Option<TokenUsage> = serde_json::from_value(response["usage"].take())?;
    let replay_state = response
        .as_object_mut()
        .and_then(|response| response.remove("replayState"));
    Ok(ModelOutput {
        blocks,
        finish,
        usage,
        replay_state,
    })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn has_expression(value: &Value) -> bool {
    match value {
        Value::Object(fields) => {
            fields.contains_key("__jsExpr") || fields.values().any(has_expression)
        }
        Value::Array(items) => items.iter().any(has_expression),
        _ => false,
    }
}
