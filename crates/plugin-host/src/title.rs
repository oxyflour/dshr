use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct TitleProviderSettings {
    all_prompts: bool,
    title: Value,
    llm: Value,
    api_key_env: String,
    limits: Limits,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    max_input_bytes: usize,
    max_output_tokens: u64,
    timeout_ms: u64,
}

impl TitleProviderSettings {
    /// Resolve the two shipped providers through the Desktop user's patch layer.
    pub fn desktop_profile(home: &Path, llm: &Value) -> io::Result<Option<Self>> {
        const FIRST: (&str, &str) = (
            "session-title-llm",
            "@deepseek-ai/dsh-session-title-first-prompt-llm",
        );
        const ALL: (&str, &str) = (
            "optional-session-title-all-prompts",
            "@deepseek-ai/dsh-session-title-all-prompts-llm",
        );
        let profile = home.join("profiles/desktop");
        let experimental = match fs::read(profile.join("package.json")) {
            Ok(bytes) => {
                let package: Value = serde_json::from_slice(&bytes)?;
                package["dsh"]["profile"]["bundles"]
                    .as_array()
                    .is_some_and(|bundles| {
                        bundles.iter().any(|bundle| {
                            bundle == "@deepseek-ai/dsh-experimental-session-titles-bundle"
                        })
                    })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        let mut defaults = vec![json!({"id": FIRST.0, "name": FIRST.1, "disabled": experimental})];
        if experimental {
            defaults.push(json!({"id": ALL.0, "name": ALL.1}));
        }
        let entries =
            crate::profile::local_builtin_entries(&profile.join("cordis.patch.yml"), defaults)?;
        let mut enabled = entries.iter().filter_map(|entry| {
            let all_prompts = entry["id"] == ALL.0 && entry["name"] == ALL.1;
            let first_prompt = entry["id"] == FIRST.0 && entry["name"] == FIRST.1;
            ((all_prompts || first_prompt)
                && matches!(&entry["disabled"], Value::Null | Value::Bool(false)))
            .then_some((entry, all_prompts))
        });
        let Some((entry, all_prompts)) = enabled.next() else {
            return Ok(None);
        };
        if enabled.next().is_some() {
            return Ok(None);
        }
        let defaults = json!({"targetWords": 5, "targetCjkCharacters": 10,
            "maxInputBytes": 4096, "maxOutputTokens": if all_prompts { 64 } else { 4096 }, "timeoutMs": 60000});
        let mut provider = Self::from_config(entry.get("config").unwrap_or(&defaults), llm)?;
        provider.all_prompts = all_prompts;
        Ok(Some(provider))
    }

    pub fn from_config(title: &Value, llm: &Value) -> io::Result<Self> {
        let limits = Limits::deserialize(title).map_err(io::Error::other)?;
        if limits.max_input_bytes == 0
            || !(1..(1 << 53)).contains(&limits.max_output_tokens)
            || !(1..=i32::MAX as u64).contains(&limits.timeout_ms)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid title provider limits",
            ));
        }
        let config = match llm {
            Value::Object(_) => llm.clone(),
            Value::Null => json!({}),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid title LLM configuration",
                ));
            }
        };
        Ok(Self {
            all_prompts: false,
            title: title.clone(),
            api_key_env: crate::profile::deepseek_api_key_env(&config)?.to_owned(),
            llm: config,
            limits,
        })
    }

    pub fn all_prompts(&self) -> bool {
        self.all_prompts
    }

    pub fn provider_id(&self) -> &'static str {
        if self.all_prompts {
            "session-title-all-prompts-llm"
        } else {
            "session-title-first-prompt-llm"
        }
    }

    pub fn still_selected(&self, home: &Path) -> io::Result<bool> {
        Ok(
            Self::desktop_profile(home, &self.llm)?.is_some_and(|current| {
                current.all_prompts == self.all_prompts && current.title == self.title
            }),
        )
    }

    pub fn route(&self, recorded: &Value) -> Value {
        json!({"provider": self.title.get("provider").unwrap_or(&recorded["provider"]),
            "model": self.title.get("model").unwrap_or(&recorded["model"])})
    }

    pub fn max_output_tokens(&self) -> u64 {
        self.limits.max_output_tokens
    }

    pub fn max_input_bytes(&self) -> usize {
        self.limits.max_input_bytes
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.limits.timeout_ms) + Duration::from_secs(8)
    }

    pub fn api_key_env(&self) -> &str {
        &self.api_key_env
    }

    pub(crate) fn plugin_args(&self) -> Value {
        json!({"title": self.title, "llm": self.llm, "allPrompts": self.all_prompts, "adapter": include_str!("title.mjs")})
    }
}
