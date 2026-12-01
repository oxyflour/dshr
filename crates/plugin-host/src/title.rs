use std::io;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct TitleProviderSettings {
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
            title: title.clone(),
            api_key_env: crate::profile::deepseek_api_key_env(&config)?.to_owned(),
            llm: config,
            limits,
        })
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

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_millis(self.limits.timeout_ms) + Duration::from_secs(8)
    }

    pub(crate) fn api_key_env(&self) -> &str {
        &self.api_key_env
    }

    pub(crate) fn plugin_args(&self) -> Value {
        json!({"title": self.title, "llm": self.llm, "adapter": include_str!("title.mjs")})
    }
}
