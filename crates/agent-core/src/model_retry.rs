use std::collections::HashSet;
use std::fmt;
use std::io;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Cancellation, invalid};

const DEFAULT_CODES: [&str; 5] = [
    "EMPTY_RESPONSE",
    "RATE_LIMIT",
    "SERVER",
    "TIMEOUT",
    "TRANSPORT",
];
const MAX_TIMER_MS: f64 = 2_147_483_647.0;

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
enum Settings {
    Normal {
        #[serde(rename = "maxRetries", default = "default_max_retries")]
        max_retries: f64,
        #[serde(rename = "retryableCodes", default = "default_codes")]
        retryable_codes: Vec<String>,
        #[serde(default)]
        backoff: Backoff,
    },
    Always {
        #[serde(rename = "maxRetries", default)]
        _max_retries: Option<serde::de::IgnoredAny>,
        #[serde(rename = "retryableCodes", default)]
        _retryable_codes: Option<serde::de::IgnoredAny>,
        #[serde(default)]
        backoff: Backoff,
    },
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Backoff {
    initial_delay_ms: f64,
    max_delay_ms: f64,
    jitter_ratio: f64,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            initial_delay_ms: 500.0,
            max_delay_ms: 10_000.0,
            jitter_ratio: 0.1,
        }
    }
}

const fn default_max_retries() -> f64 {
    5.0
}

fn default_codes() -> Vec<String> {
    DEFAULT_CODES.map(str::to_owned).into()
}

pub struct ModelRetryPolicy {
    pub(crate) mode: &'static str,
    pub(crate) max_retries: Option<u64>,
    pub(crate) key: String,
    retryable_codes: Vec<String>,
    backoff: Backoff,
}

impl ModelRetryPolicy {
    pub fn from_profile(config: Option<&Value>) -> io::Result<Self> {
        let settings = config
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| invalid(format!("llm-deepseek retryPolicy: {error}")))?
            .unwrap_or_else(|| Settings::Normal {
                max_retries: default_max_retries(),
                retryable_codes: default_codes(),
                backoff: Backoff::default(),
            });
        let (mode, max_retries, mut retryable_codes, backoff) = match settings {
            Settings::Normal {
                max_retries,
                retryable_codes,
                backoff,
            } => ("normal", Some(max_retries), retryable_codes, backoff),
            Settings::Always { backoff, .. } => ("always", None, Vec::new(), backoff),
        };
        if max_retries.is_some_and(|max| {
            !(0.0..(1_u64 << 53) as f64).contains(&max)
                || max.fract() != 0.0
                || retryable_codes.is_empty()
                || retryable_codes.iter().any(String::is_empty)
                || retryable_codes.iter().collect::<HashSet<_>>().len() != retryable_codes.len()
        }) {
            return Err(invalid(
                "llm-deepseek retryPolicy requires a safe retry count and unique nonempty codes",
            ));
        }
        let max_retries = max_retries.map(|max| max as u64);
        if !(0.0 < backoff.initial_delay_ms
            && backoff.initial_delay_ms <= backoff.max_delay_ms
            && backoff.max_delay_ms <= MAX_TIMER_MS
            && (0.0..=1.0).contains(&backoff.jitter_ratio))
        {
            return Err(invalid(
                "llm-deepseek retryPolicy has invalid backoff limits",
            ));
        }
        retryable_codes.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        let timing = format!(
            "{},{},{}",
            js_number(backoff.initial_delay_ms),
            js_number(backoff.max_delay_ms),
            js_number(backoff.jitter_ratio)
        );
        let key = match max_retries {
            Some(max) => format!(
                r#"["normal",{max},{},{timing}]"#,
                serde_json::to_string(&retryable_codes)?
            ),
            None => format!(r#"["always",{timing}]"#),
        };
        Ok(Self {
            mode,
            max_retries,
            key,
            retryable_codes,
            backoff,
        })
    }

    pub(crate) fn delay(&self, failure: &RequestFailure, retry: u64) -> io::Result<Option<f64>> {
        if self
            .max_retries
            .is_some_and(|max| retry > max || !self.retryable_codes.contains(&failure.code))
        {
            return Ok(None);
        }
        if let Some(delay) = failure.provider_retry_after_ms {
            if delay <= self.backoff.max_delay_ms {
                return Ok(Some(delay));
            }
            if self.max_retries.is_some() {
                return Ok(None);
            }
        }
        let backoff = &self.backoff;
        let jitter = if backoff.jitter_ratio == 0.0 {
            1.0
        } else {
            let mut bits = [0; 8];
            getrandom::fill(&mut bits).map_err(|error| io::Error::other(error.to_string()))?;
            let sample = (u64::from_ne_bytes(bits) >> 11) as f64 / ((1_u64 << 53) - 1) as f64;
            1.0 - backoff.jitter_ratio + 2.0 * backoff.jitter_ratio * sample
        };
        let local = (backoff.initial_delay_ms * 2_f64.powi((retry - 1).min(1024) as i32))
            .min(backoff.max_delay_ms);
        Ok(Some((local * jitter).min(backoff.max_delay_ms)))
    }
}

fn js_number(value: f64) -> String {
    if value == 0.0 {
        "0".into()
    } else if value < 0.000001 {
        format!("{value:e}")
    } else {
        value.to_string()
    }
}

pub(crate) fn wait(delay_ms: f64, cancellation: &Cancellation) -> io::Result<()> {
    // Node timers truncate a fractional delay and use at least one millisecond.
    let until = Instant::now() + Duration::from_millis((delay_ms as u64).max(1));
    while let Some(remaining) = until.checked_duration_since(Instant::now()) {
        cancellation.check()?;
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
    cancellation.check()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequestFailure {
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_retry_after_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) offload_images: Option<usize>,
    #[serde(skip)]
    pub(crate) stale_file_ids: Vec<String>,
}

impl fmt::Display for RequestFailure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(out)
    }
}

impl std::error::Error for RequestFailure {}

impl RequestFailure {
    pub(crate) fn compatibility(code: &str, status: Option<u32>) -> io::Error {
        let message = match code {
            "ACCOUNT_SIGN_IN_REQUIRED" => {
                "Sign in to DeepSeek using the configured DSH account profile.".into()
            }
            "ACCOUNT_TOKEN_INVALID" => {
                "DeepSeek rejected the stored account token. Sign in again.".into()
            }
            _ => format!("Compatibility model provider failed ({code})"),
        };
        io::Error::other(Self {
            code: code.into(),
            message,
            status,
            provider_retry_after_ms: None,
            offload_images: None,
            stale_file_ids: Vec::new(),
        })
    }

    pub(crate) fn get(error: &io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }

    pub(crate) fn is_context_overflow(&self) -> bool {
        self.code == "CONTEXT_WINDOW_EXCEEDED"
    }

    pub(crate) fn local(code: &str, kind: io::ErrorKind, message: impl Into<String>) -> io::Error {
        io::Error::new(
            kind,
            Self {
                code: code.into(),
                message: message.into(),
                status: None,
                provider_retry_after_ms: None,
                offload_images: None,
                stale_file_ids: Vec::new(),
            },
        )
    }

    pub(crate) fn image_offload(representation: &str, count: usize) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            Self {
                code: "IMAGE_OFFLOAD_REQUIRED".into(),
                message: format!(
                    "DeepSeek Messages {representation} request images exceed the route budget; {count} more oldest occurrence(s) must be offloaded."
                ),
                status: None,
                provider_retry_after_ms: None,
                offload_images: Some(count),
                stale_file_ids: Vec::new(),
            },
        )
    }

    pub(crate) fn logged(error: &io::Error) -> Value {
        match Self::get(error) {
            Some(failure) => serde_json::json!(failure),
            None => {
                serde_json::json!({"message": error.to_string(), "code": if error.kind() == io::ErrorKind::Interrupted { "ABORTED" } else { "UNKNOWN" }})
            }
        }
    }

    pub(crate) fn provider(status: Option<u32>, raw: &Value, retry: Option<f64>) -> io::Error {
        Self::provider_with_files(status, raw, retry, &[])
    }

    pub(crate) fn provider_with_files(
        status: Option<u32>,
        raw: &Value,
        retry: Option<f64>,
        file_ids: &[&str],
    ) -> io::Error {
        let data = &raw["error"];
        let kind = data["type"].as_str().unwrap_or_default();
        // Provider messages may echo credentials. Use them for classification only.
        let original_detail = format!(
            "{kind} {} {}",
            data["code"].as_str().unwrap_or_default(),
            data["message"].as_str().unwrap_or_default()
        );
        let detail = original_detail
            .to_ascii_lowercase()
            .replace(['_', '-'], " ");
        let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
        let stale_file_ids = if !file_ids.is_empty()
            && matches!(status, Some(400 | 404 | 410))
            && detail
                .split_whitespace()
                .any(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()) == "file")
            && [
                "expired",
                "not found",
                "deleted",
                "does not exist",
                "do not exist",
                "invalid file id",
                "file id is invalid",
                "not created under",
            ]
            .iter()
            .any(|word| detail.contains(word))
        {
            let named: Vec<_> = file_ids
                .iter()
                .copied()
                .filter(|id| {
                    original_detail
                        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                        .any(|word| word == *id)
                })
                .collect();
            if named.is_empty() {
                file_ids.iter().map(|id| (*id).to_owned()).collect()
            } else {
                named.into_iter().map(str::to_owned).collect()
            }
        } else {
            Vec::new()
        };
        let code = if matches!(status, Some(401 | 403))
            || matches!(kind, "authentication_error" | "permission_error")
        {
            "AUTH".into()
        } else if status == Some(402)
            || [
                "insufficient quota",
                "insufficient balance",
                "insufficient credit",
                "quota exceeded",
                "quota exhausted",
                "quota reached",
                "exceeded your quota",
                "exceeds the quota",
                "exceed quota",
                "usage limit reached",
                "usage limit exceeded",
                "usage limit exhausted",
                "balance exhausted",
                "balance depleted",
                "credits exhausted",
                "credits depleted",
                "out of credit",
                "out of budget",
            ]
            .iter()
            .any(|token| detail.contains(token))
        {
            "QUOTA".into()
        } else if status == Some(429) || kind == "rate_limit_error" {
            "RATE_LIMIT".into()
        } else if context_overflow(&detail) {
            "CONTEXT_WINDOW_EXCEEDED".into()
        } else if matches!(status, Some(400 | 413)) || kind == "invalid_request_error" {
            "INVALID_REQUEST".into()
        } else if status.is_none_or(|status| status >= 500)
            || matches!(kind, "api_error" | "overloaded_error")
        {
            "SERVER".into()
        } else {
            format!("HTTP_{}", status.expect("HTTP status"))
        };
        let auth = code == "AUTH";
        let message = match status {
            Some(status) if auth => format!("DeepSeek rejected credentials (HTTP {status})"),
            Some(status) => format!("DeepSeek Messages returned HTTP {status} ({code})"),
            None => format!("DeepSeek returned an SSE error ({code})"),
        };
        io::Error::new(
            if auth {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::Other
            },
            Self {
                code,
                message,
                status,
                provider_retry_after_ms: retry,
                offload_images: None,
                stale_file_ids,
            },
        )
    }
}

fn context_overflow(detail: &str) -> bool {
    if detail.contains("context length") || detail.contains("context window") {
        return ["maximum", "exceed", "overflow", "too long", "too large"]
            .iter()
            .any(|token| detail.contains(token));
    }
    // Some compatible providers report the two token counts as context size.
    // Do not treat unrelated size limits elsewhere in the message as overflow.
    detail.match_indices("context size").any(|(end, _)| {
        let prefix = &detail[..end];
        let Some((subject, qualifier)) = prefix.rsplit_once(" exceed") else {
            return false;
        };
        qualifier.len() <= 40
            && ["request", "input", "prompt", "message"]
                .iter()
                .any(|word| {
                    subject
                        .rsplit_once(word)
                        .is_some_and(|(_, gap)| gap.len() <= 40)
                })
    })
}

#[test]
fn provider_context_size_overflow_is_distinct_from_invalid_arguments() {
    let classify = |status, message: &str| {
        let body =
            serde_json::json!({"error": {"type": "invalid_request_error", "message": message}});
        let failure = RequestFailure::provider(Some(status), &body, None);
        RequestFailure::get(&failure).unwrap().code.clone()
    };
    let overflow = "request (127113 tokens) exceeds the available context size (32768 tokens)";
    assert_eq!(classify(400, overflow), "CONTEXT_WINDOW_EXCEEDED");
    assert_eq!(classify(401, overflow), "AUTH");
    assert_eq!(
        classify(400, "request requires context size"),
        "INVALID_REQUEST"
    );
    assert_eq!(
        classify(400, "upload size exceeds limit"),
        "INVALID_REQUEST"
    );
}
