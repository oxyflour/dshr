use std::collections::BTreeSet;
use std::convert::Infallible;
use std::io;
use std::path::Path;
use std::sync::Arc;

use cordis_core::{Context, InjectSpec, Plugin, Service};
use serde::Serialize;
use serde_json::{Value, json};

use super::profile::{DSH_VERSION, ProfilePlan, read_manifest, require_version};
use super::{Executor, Node, Projections, Sessions};

const NATIVE_TOOLS: [(&str, &str); 4] = [
    ("system-prompt", "@deepseek-ai/dsh-system-prompt"),
    ("tools", "@deepseek-ai/dsh-tools"),
    (
        "tool-executor-native",
        "@deepseek-ai/dsh-tool-executor-native",
    ),
    (
        "timeout-policy",
        "@deepseek-ai/dsh-tool-call-timeout-policy",
    ),
];

#[derive(Serialize)]
pub(crate) struct Mount {
    pub(crate) id: &'static str,
    config: Value,
}

pub(crate) fn standard_tool_packages(mounts: &[Mount]) -> Option<Vec<&'static str>> {
    mounts
        .iter()
        .map(|mount| {
            let standard = if mount.id == "system-prompt" {
                mount.config == json!({"personaPrefix": ""})
                    || mount.config
                        == json!({"personaPrefix": "You are a coding agent powered by the {{model}} model."})
            } else {
                mount.config.is_null()
            };
            if standard && mount.id == "tool-registry-native" {
                return Some("@deepseek-ai/dsh-tool-registry-native");
            }
            NATIVE_TOOLS
                .iter()
                .find(|(id, _)| standard && *id == mount.id)
                .map(|(_, package)| *package)
        })
        .collect()
}

pub(crate) fn locked_packages_present(installation: &Path, mut packages: Vec<&str>) -> bool {
    let current = read_manifest(&installation.join("node_modules/@deepseek-ai/dsh/package.json"))
        .is_ok_and(|manifest| manifest["version"] == super::profile::DSH_03);
    packages.extend(["@deepseek-ai/dsh", "@deepseek-ai/cordis"]);
    packages.into_iter().all(|name| {
        let name = match (current, name) {
            (true, "@deepseek-ai/dsh-tool-executor-native") => "@deepseek-ai/dsh-tool-registry-native",
            _ => name,
        };
        let package = installation.join("node_modules").join(name);
        let path = package.join("package.json");
        let version = if name == "@deepseek-ai/cordis" {
            if current { "4.2.0" } else { "4.1.0" }
        } else if current {
            super::profile::DSH_03
        } else {
            DSH_VERSION
        };
        read_manifest(&path)
            .and_then(|manifest| {
                require_version(&manifest, &path, name, Some(version))?;
                Ok(manifest["exports"]["./package.json"] == "./package.json"
                    && (name == "@deepseek-ai/dsh"
                        || (manifest["exports"]["."]["default"] == "./lib/index.js"
                            && package.join("lib").join("index.js").is_file())))
            })
            .unwrap_or(false)
    })
}

pub(crate) fn native_tool_mounts(profile: Option<&ProfilePlan>) -> io::Result<Vec<Mount>> {
    let Some(profile) = profile else {
        return Ok(NATIVE_TOOLS
            .into_iter()
            .map(|(id, _)| Mount {
                id,
                config: match id {
                    "system-prompt" => json!({"personaPrefix": ""}),
                    _ => Value::Null,
                },
            })
            .collect());
    };
    let mut mounts = Vec::with_capacity(NATIVE_TOOLS.len());
    for (id, package) in NATIVE_TOOLS {
        let (id, package) = if id == "tool-executor-native" && profile.upstream_version == crate::profile::DSH_03 {
            ("tool-registry-native", "@deepseek-ai/dsh-tool-registry-native")
        } else {
            (id, package)
        };
        if id == "timeout-policy"
            && profile
                .entries
                .iter()
                .rev()
                .find(|entry| entry["id"] == id)
                .is_none_or(|entry| entry["disabled"] == true)
        {
            continue;
        }
        mounts.push(Mount {
            id,
            config: literal_config(profile, id, package)?.clone(),
        });
    }
    Ok(mounts)
}

pub fn literal_config<'a>(
    profile: &'a ProfilePlan,
    id: &str,
    package: &str,
) -> io::Result<&'a Value> {
    let config = profile.enabled_config(id, package)?;
    if contains_expression(config) || !config.is_null() && !config.is_object() {
        return Err(invalid(format!(
            "{id} requires literal configuration for tool execution"
        )));
    }
    Ok(config)
}

pub struct ToolChainSettings {
    mounts: Vec<Mount>,
    allow_parallel: bool,
    expected_schema: Option<Value>,
}

impl ToolChainSettings {
    pub fn stock_todo(allow_parallel: bool) -> Self {
        let mut mounts = native_tool_mounts(None).expect("default tool config");
        mounts.push(Mount {
            id: "tool-todo",
            config: json!({"allowParallelInProgress": allow_parallel}),
        });
        Self {
            mounts,
            allow_parallel,
            expected_schema: None,
        }
    }

    pub fn from_profile(profile: &ProfilePlan) -> io::Result<Self> {
        for (id, package) in [
            ("session", "@deepseek-ai/dsh-session"),
            ("session-projection", "@deepseek-ai/dsh-session-projection"),
        ] {
            let config = profile.enabled_config(id, package)?;
            if !config.is_null() && !config.as_object().is_some_and(|config| config.is_empty()) {
                return Err(invalid(format!(
                    "tool execution does not support {id} config overrides"
                )));
            }
        }
        let mut mounts = native_tool_mounts(Some(profile))?;
        let config = literal_config(profile, "tool-todo", "@deepseek-ai/dsh-tool-todo")?;
        let allow_parallel = config["allowParallelInProgress"]
            .as_bool()
            .ok_or_else(|| invalid("tool-todo requires a boolean allowParallelInProgress"))?;
        mounts.push(Mount {
            id: "tool-todo",
            config: config.clone(),
        });
        Ok(Self {
            mounts,
            allow_parallel,
            expected_schema: None,
        })
    }

    pub fn allow_parallel(&self) -> bool {
        self.allow_parallel
    }

    pub fn supports_native(&self) -> bool {
        self.standard_packages().is_some()
    }

    fn standard_packages(&self) -> Option<Vec<&'static str>> {
        let (todo, shared) = self.mounts.split_last()?;
        if todo.id != "tool-todo"
            || todo.config != json!({"allowParallelInProgress": self.allow_parallel})
        {
            return None;
        }
        standard_tool_packages(shared)
    }

    /// Return the pinned model schema when the CLI can defer starting Node.
    pub fn defer_activation(&mut self, installation: &Path) -> io::Result<Option<Value>> {
        let Some(mut packages) = self.standard_packages() else {
            return Ok(None);
        };
        packages.extend([
            "@deepseek-ai/dsh-session",
            "@deepseek-ai/dsh-session-projection",
            "@deepseek-ai/dsh-tool-todo",
        ]);
        if !locked_packages_present(installation, packages) {
            return Ok(None);
        }
        let schema = self.pinned_schema()?;
        self.expected_schema = Some(schema.clone());
        Ok(Some(schema))
    }

    pub fn pinned_schema(&self) -> io::Result<Value> {
        let mut catalog: Value = serde_json::from_str(include_str!("todo-tool-schema.json"))?;
        let schema = catalog[if self.allow_parallel {
            "parallel"
        } else {
            "single"
        }]
        .take();
        if catalog["version"] != DSH_VERSION || !valid_todo_schema(&schema) {
            return Err(invalid("invalid locked DSH todo tool schema"));
        }
        Ok(schema)
    }
}

impl Default for ToolChainSettings {
    fn default() -> Self {
        Self::stock_todo(true)
    }
}

pub(crate) fn contains_expression(value: &Value) -> bool {
    match value {
        Value::Object(fields) => {
            fields.contains_key("__jsExpr") || fields.values().any(contains_expression)
        }
        Value::Array(items) => items.iter().any(contains_expression),
        _ => false,
    }
}

pub(super) struct ToolChain;

pub(super) struct ToolService {
    pub(super) executor: Arc<Executor>,
    pub(super) generation: u64,
    pub(super) schema: Value,
}

impl Service for ToolService {
    const NAME: &'static str = "dshTools";
}

impl Plugin for ToolChain {
    type Config = ToolChainSettings;
    type Input = ToolChainSettings;
    type PrepareError = Infallible;
    type ApplyError = io::Error;

    fn prepare(&self, settings: ToolChainSettings) -> Result<ToolChainSettings, Infallible> {
        Ok(settings)
    }

    fn inject(&self) -> InjectSpec {
        InjectSpec::none()
            .require(Node::NAME)
            .require(Sessions::NAME)
            .require(Projections::NAME)
    }

    async fn apply(&self, ctx: Context, settings: &ToolChainSettings) -> io::Result<()> {
        let executor = ctx
            .try_service::<Node>()
            .map_err(io::Error::other)?
            .0
            .clone();
        let mut receipt = executor
            .request_payload("tools/activate", json!({"mounts": settings.mounts}), None)
            .await?;
        let generation = receipt["generation"]
            .as_u64()
            .ok_or_else(|| invalid("missing tool chain generation"))?;
        let cleanup = executor.clone();
        let _cleanup = ctx
            .effect(move || async move {
                if cleanup.is_alive().await
                    && cleanup
                        .request("tools/deactivate", json!({"generation": generation}))
                        .await
                        .is_err()
                {
                    cleanup.stop().await;
                }
            })
            .map_err(io::Error::other)?;
        let schema = receipt["schema"].take();
        if !valid_todo_schema(&schema) {
            return Err(invalid("invalid DSH todo tool schema"));
        }
        if settings
            .expected_schema
            .as_ref()
            .is_some_and(|expected| expected != &schema)
        {
            return Err(invalid(
                "original todo tool schema differs from the registered definition",
            ));
        }
        let _publication = ctx
            .provide(Arc::new(ToolService {
                executor,
                generation,
                schema,
            }))
            .map_err(io::Error::other)?;
        Ok(())
    }
}

fn valid_todo_schema(schema: &Value) -> bool {
    schema["name"] == "todo_write"
        && schema["description"].is_string()
        && schema["parameters"].is_object()
}

/// Verify the worker event before it enters the host's authoritative log.
pub fn validate_todo_event(data: &Value, allow_parallel: bool) -> io::Result<()> {
    let todos = data
        .as_object()
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get("todos"))
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("missing todos in the tool event"))?;
    let mut seen = BTreeSet::new();
    let mut active = 0;
    for todo in todos {
        todo.as_object()
            .filter(|fields| fields.len() == 2)
            .and_then(|fields| fields.get("content"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty() && seen.insert(*text))
            .ok_or_else(|| invalid("todo/write requires distinct nonempty content"))?;
        match todo["status"].as_str() {
            Some("in_progress") => active += 1,
            Some("pending" | "completed") => {}
            _ => return Err(invalid("invalid todo status")),
        }
    }
    if !allow_parallel && active > 1 {
        return Err(invalid("todo/write exceeds the selected parallel policy"));
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
