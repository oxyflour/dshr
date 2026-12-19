use std::io;
use std::path::Path;
use std::{collections::BTreeMap, env};

use crate::model_retry::RequestFailure;
use crate::{
    Cancellation, Model, ModelBlock, ModelDelta, ModelFinish, ModelInput, ModelOutput,
    ModelRequestMetadata, ReasoningEffort, SessionModel, TextKind, TokenUsage, ToolCall,
    ToolUpdate,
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

pub struct DesktopCompatModels(ProfilePlan);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct DesktopModelGroup {
    pub id: String,
    pub name: String,
    pub models: Vec<DesktopModelOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct DesktopModelOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<DesktopModelReasoning>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct DesktopModelReasoning {
    #[serde(
        default,
        rename = "defaultEffort",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_effort: Option<String>,
    pub efforts: Vec<DesktopModelEffort>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct DesktopModelEffort {
    pub id: String,
    pub name: String,
}

// Only skip provider discovery for a known signed-out store. Preserve the
// provider's diagnostics for unreadable files and future credential formats.
fn signed_out(home: &Path) -> bool {
    let path = home.join(".credentials.yaml");
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => return error.kind() == io::ErrorKind::NotFound,
    };
    dshr_plugin_host::profile::parse_yaml_document(&path, &source).is_ok_and(|doc| {
        doc["version"] == 1
            && (doc["records"].is_null()
                || doc["records"]
                    .as_object()
                    .is_some_and(|records| records.is_empty()))
    })
}

impl DesktopCompatModels {
    pub fn load(home: &Path) -> io::Result<Self> {
        let mut entries: Vec<_> = [
            ("llm", "@deepseek-ai/dsh-llm"),
            (
                "llm-deepseek-account",
                "@deepseek-ai/dsh-llm-deepseek-account",
            ),
            ("llm-pi-ai", "@deepseek-ai/dsh-llm-pi-ai"),
            ("credentials", "@deepseek-ai/dsh-credentials-local"),
            ("authorization", "@deepseek-ai/dsh-authorization"),
            ("deepseek-account", "@deepseek-ai/dsh-deepseek-account"),
        ]
        .into_iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect();
        // The Desktop profile mounts the platform authorization flow on Windows and macOS.
        entries[5]["config"] = json!({
            "desktopPlatform": if cfg!(windows) { Some("win32") } else if cfg!(target_os = "macos") { Some("darwin") } else { None },
        });
        Ok(Self(ProfilePlan::desktop_builtins(home, entries)?))
    }

    pub fn route<'a>(&'a self, selection: &'a SessionModel) -> io::Result<Option<CompatRoute<'a>>> {
        CompatRoute::for_selection(
            &self.0,
            &selection.provider,
            &selection.model,
            selection.reasoning_effort.as_deref(),
        )
    }

    pub async fn catalog(
        &self,
        executable: &Path,
        home: &Path,
    ) -> io::Result<Vec<DesktopModelGroup>> {
        let account_selection = SessionModel {
            provider: "deepseek-account".into(),
            model: String::new(),
            reasoning_effort: None,
        };
        let account = self
            .route(&account_selection)
            .ok()
            .flatten()
            .filter(|route| route.account.is_some());
        let profiles: BTreeMap<_, _> = self
            .0
            .enabled_config("llm-pi-ai", "@deepseek-ai/dsh-llm-pi-ai")
            .ok()
            .and_then(|pi| pi["providers"].as_object())
            .into_iter()
            .flatten()
            .filter(|(id, config)| {
                id.as_str() != "deepseek-official"
                    && (id.as_str() != "deepseek-account" || account.is_none())
                    && !has_expression(config)
            })
            .collect();
        // A default account adapter is installed even when signed out. With
        // no grant store there is no provider to query. Keep custom credential
        // paths and explicit PI providers on their original discovery path.
        let no_grants = account.as_ref().is_some_and(|route| {
            route
                .credentials
                .is_some_and(|config| config["path"].is_null())
                && signed_out(home)
        });
        if (account.is_none() || no_grants) && profiles.is_empty() {
            return Ok(Vec::new());
        }
        let inherited: BTreeMap<_, _> = profiles
            .values()
            .filter_map(|config| credential_ref(config).ok().flatten())
            .filter_map(|name| env::var(name).ok().map(|value| (name, value)))
            .collect();
        let credentials = self
            .0
            .enabled_config("credentials", "@deepseek-ai/dsh-credentials-local")
            .ok()
            .filter(|config| !has_expression(config))
            .map(credential_config);
        let worker = CompatModelWorker::open_desktop(
            crate::plugin_runtime(),
            executable,
            home,
            None,
            json!({
                "profile": account.as_ref().map(|route| route.config),
                "account": account.and_then(|route| route.account),
                "credentials": credentials,
                "desktop": true,
                "profiles": profiles,
                "inherited": inherited,
                "baseUrl": env::var("DEEPSEEK_BASE_URL").ok(),
            }),
        )
        .await?;
        let catalog = worker.catalog().await;
        worker.close().await;
        Ok(serde_json::from_value(catalog?)?)
    }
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
        if provider != "deepseek-account"
            && entry("llm-pi-ai")
                .and_then(|pi| pi["config"]["providers"].get(provider))
                .is_none()
        {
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
        Self::for_selection(plan, provider, model, effort)
    }

    fn for_selection(
        plan: &'a ProfilePlan,
        provider: &'a str,
        model: &'a str,
        effort: Option<&'a str>,
    ) -> io::Result<Option<Self>> {
        let entry = |id: &str| plan.entries.iter().rev().find(|entry| entry["id"] == id);
        let pi_config = entry("llm-pi-ai").and_then(|pi| pi["config"]["providers"].get(provider));
        let account_route = provider == "deepseek-account"
            && (entry("llm-deepseek-account").is_none_or(|adapter| adapter["disabled"] != true)
                || pi_config.is_none());
        if !account_route && pi_config.is_none() {
            return Ok(None);
        }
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
        self.open_runtime(installation, home, false, effort)
    }

    pub fn open_desktop(
        self,
        executable: &Path,
        home: &Path,
        effort: Option<ReasoningEffort>,
    ) -> io::Result<impl Model + use<>> {
        self.open_runtime(executable, Some(home), true, effort)
    }

    fn open_runtime(
        self,
        engine: &Path,
        home: Option<&Path>,
        desktop: bool,
        effort: Option<ReasoningEffort>,
    ) -> io::Result<CompatModel> {
        let key = if self.account.is_none() {
            credential_ref(self.config)?.and_then(env::var_os)
        } else {
            None
        };
        let credentials = self.credentials.map(credential_config);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let config = json!({
            "provider": self.provider, "model": self.model, "profile": self.config, "credentials": credentials,
            "account": self.account, "desktop": desktop,
            "baseUrl": (desktop && self.account.is_some()).then(|| env::var("DEEPSEEK_BASE_URL").ok()).flatten(),
        });
        let worker = runtime.block_on(async {
            if desktop {
                CompatModelWorker::open_desktop(
                    crate::plugin_runtime(),
                    engine,
                    home.ok_or_else(|| invalid("desktop model home is required"))?,
                    key.as_deref(),
                    config,
                )
                .await
            } else {
                CompatModelWorker::open(engine, home, key.as_deref(), config).await
            }
        })?;
        let info = runtime.block_on(worker.metadata());
        let result = info.and_then(|info| {
            if info["unavailable"] == true {
                return Err(invalid(
                    "此模型当前不可用。请检查原版模型设置和账号登录状态。",
                ));
            }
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

fn credential_ref(config: &Value) -> io::Result<Option<&str>> {
    config
        .get("apiKeyEnv")
        .map(|reference| {
            reference
                .as_str()
                .filter(|name| !name.is_empty() && !name.contains(['\0', '=']))
                .ok_or_else(|| invalid("llm-pi-ai apiKeyEnv requires a credential name"))
        })
        .transpose()
}

fn credential_config(config: &Value) -> Value {
    if config.is_null() {
        json!({})
    } else {
        config.clone()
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
            "liveToolArguments": input.live_tool_arguments,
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
#[serde(tag = "type", rename_all = "kebab-case")]
#[allow(clippy::enum_variant_names)]
pub(crate) enum Delta {
    TextDelta {
        index: usize,
        text: String,
    },
    ReasoningDelta {
        index: usize,
        text: String,
    },
    ToolCallDelta {
        index: usize,
        id: String,
        name: Option<String>,
        #[serde(rename = "argumentsDelta")]
        arguments_delta: String,
    },
    BlockEnd {
        index: usize,
        block: LiveToolCall,
    },
}

#[derive(Deserialize)]
pub(crate) struct LiveToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl Delta {
    pub(crate) fn emit(
        &self,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        use crate::ToolArguments;
        emit(match self {
            Self::TextDelta { index, text } => ModelDelta::Text {
                index: *index,
                kind: TextKind::Text,
                text,
            },
            Self::ReasoningDelta { index, text } => ModelDelta::Text {
                index: *index,
                kind: TextKind::Reasoning,
                text,
            },
            Self::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => ModelDelta::ToolCall {
                index: *index,
                id,
                name: name.as_deref(),
                arguments: ToolArguments::Fragment(arguments_delta),
            },
            Self::BlockEnd { index, block } => ModelDelta::ToolCall {
                index: *index,
                id: &block.id,
                name: Some(&block.name),
                arguments: ToolArguments::Complete(&block.arguments),
            },
        })
    }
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
