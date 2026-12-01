use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::executor::{Callback, Executor, ToolWorker};
use crate::profile::{DSH_VERSION, ProfilePlan};
use crate::tools::{locked_packages_present, native_tool_mounts, standard_tool_packages};

const SCHEMAS: &str = include_str!("file-tool-schemas.json");
const ADAPTER: &str = include_str!("files.mjs");

/// Runs selected DSH filesystem tools against authorized data supplied by the host.
pub struct UpstreamFileTools {
    worker: Arc<ToolWorker>,
    settings: Value,
    schemas: Vec<Value>,
    executor: Mutex<Option<Arc<Executor>>>,
}

impl UpstreamFileTools {
    pub fn supports_native_dependencies(profile: Option<&ProfilePlan>) -> io::Result<bool> {
        let mounts = native_tool_mounts(profile)?;
        Ok(standard_tool_packages(&mounts).is_some())
    }

    pub fn mutation_schema(name: &str) -> io::Result<Value> {
        if !matches!(name, "write" | "edit") {
            return Err(io::Error::other("unknown filesystem mutation schema"));
        }
        Ok(locked_schemas(&Value::Null, &[name])?.remove(0))
    }

    pub fn directory_schema() -> io::Result<Value> {
        Ok(locked_schemas(&Value::Null, &["working_directory"])?.remove(0))
    }

    pub async fn open(
        worker: Arc<ToolWorker>,
        profile: Option<&ProfilePlan>,
        mut settings: Value,
    ) -> io::Result<Self> {
        let mounts = native_tool_mounts(profile)?;
        let expected = registered(&settings);
        // Custom mounts and nonstandard installations are validated by the real loader.
        let exact_limits = ["globMaxResults", "grepMaxMatches"].into_iter().all(|key| {
            settings["search"][key]
                .as_u64()
                .is_none_or(|limit| limit < (1_u64 << 53))
        });
        let deferred = exact_limits
            && standard_tool_packages(&mounts).is_some_and(|packages| {
                locked_file_packages_present(worker.installation(), packages, &expected)
            });
        settings["mounts"] = serde_json::to_value(mounts)?;
        let (executor, schemas) = if deferred {
            (None, locked_schemas(&settings, &expected)?)
        } else {
            let (executor, schemas) = start(&worker, &settings).await?;
            (Some(executor), schemas)
        };
        Ok(Self {
            worker,
            settings,
            schemas,
            executor: Mutex::new(executor),
        })
    }

    pub fn schema(&self, name: &str) -> Option<&Value> {
        self.schemas.iter().find(|schema| schema["name"] == name)
    }

    pub async fn render(
        &self,
        request: Value,
        mut save: impl FnMut(&str) -> Option<Value> + Send,
    ) -> io::Result<Value> {
        let max = request["capture"]["stdout"].as_str().map_or(0, str::len);
        let enabled = request["spillEnabled"] == true;
        let mut spill = Some(String::new());
        let mut callback = |operation: &str, args: Value| -> io::Result<Value> {
            let denied = || io::Error::other("unexpected original search spill callback");
            if !enabled || operation != "search/spill" {
                return Err(denied());
            }
            let buffer = spill.as_mut().ok_or_else(denied)?;
            let chunk = args["content"]
                .as_str()
                .filter(|chunk| !chunk.is_empty())
                .ok_or_else(denied)?;
            let last = args["last"].as_bool().ok_or_else(denied)?;
            if chunk.len() > max.saturating_sub(buffer.len()) {
                return Err(denied());
            }
            buffer.push_str(chunk);
            if last {
                let content = spill.take().expect("active search spill buffer");
                return Ok(save(&content).unwrap_or(Value::Null));
            }
            Ok(Value::Null)
        };
        let result = self.execute(request, &mut callback).await?;
        if spill.as_ref().is_some_and(|text| !text.is_empty()) {
            self.worker.shutdown().await;
            return Err(io::Error::other(
                "original search abandoned a spill transfer",
            ));
        }
        Ok(result)
    }

    pub async fn execute(
        &self,
        request: Value,
        mut reply: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        let mut slot = self.executor.lock().await;
        let executor = self.activate(&mut slot).await?;
        let call_id = request["callId"].clone();
        let owner = request["session"].clone();
        let name = request["name"].clone();
        let mut callback = |operation: &str, args: Value| {
            if args["session"] != owner || args["callId"] != call_id || args["name"] != name {
                return Err(io::Error::other(
                    "callback is outside the original filesystem tool call",
                ));
            }
            reply(operation, args)
        };
        let result = read_result(executor, request, &mut callback)
            .await
            .and_then(|result| {
                if result["callId"] == call_id {
                    Ok(result)
                } else {
                    Err(io::Error::other(
                        "original filesystem result does not match its request",
                    ))
                }
            });
        if result.is_err() {
            executor.stop().await;
        }
        result
    }

    pub async fn prepare_execution(&self) -> io::Result<()> {
        let mut slot = self.executor.lock().await;
        self.activate(&mut slot).await.map(|_| ())
    }

    async fn activate<'a>(&self, slot: &'a mut Option<Arc<Executor>>) -> io::Result<&'a Executor> {
        let alive = match slot.as_ref() {
            Some(executor) => executor.is_alive().await,
            None => false,
        };
        if !alive {
            let (new, schemas) = start(&self.worker, &self.settings).await?;
            if schemas.len() != self.schemas.len()
                || schemas.iter().any(|schema| {
                    schema["name"].as_str().and_then(|name| self.schema(name)) != Some(schema)
                })
            {
                new.stop().await;
                return Err(io::Error::other(
                    "original filesystem tool schemas differ from the registered definitions",
                ));
            }
            *slot = Some(new);
        }
        Ok(slot.as_ref().expect("active filesystem executor"))
    }
}

fn registered(settings: &Value) -> Vec<&'static str> {
    let mut expected = Vec::new();
    if settings["search"].is_object() {
        expected.extend(["glob", "grep"]);
    }
    if settings["directory"] == true {
        expected.push("working_directory");
    }
    for name in ["read", "write", "edit"] {
        if settings["file"][name] == true {
            expected.push(name);
        }
    }
    expected
}

fn locked_file_packages_present(
    installation: &Path,
    mut packages: Vec<&str>,
    expected: &[&str],
) -> bool {
    if expected.contains(&"glob") {
        packages.push("@deepseek-ai/dsh-tool-fs-search");
    }
    let text_files = expected
        .iter()
        .any(|name| matches!(*name, "read" | "write" | "edit"));
    if text_files {
        packages.push("@deepseek-ai/dsh-tool-fs");
    }
    if expected.contains(&"working_directory") {
        packages.extend([
            "@deepseek-ai/dsh-working-directory",
            "@deepseek-ai/dsh-tool-working-directory",
        ]);
    }
    if text_files || expected.contains(&"working_directory") {
        packages.push("@deepseek-ai/dsh-fs");
    }
    locked_packages_present(installation, packages)
}

fn locked_schemas(settings: &Value, names: &[&str]) -> io::Result<Vec<Value>> {
    let catalog: Value = serde_json::from_str(SCHEMAS)?;
    if catalog["version"] != DSH_VERSION {
        return Err(io::Error::other(
            "filesystem schemas are for a different DSH release",
        ));
    }
    let search = &settings["search"];
    names
        .iter()
        .map(|&name| {
            let entry = if name == "glob" && search["sampleOverCapGlobResults"] == true {
                "globSampled"
            } else {
                name
            };
            let mut schema = catalog[entry].clone();
            if schema["name"] != name {
                return Err(io::Error::other("missing locked filesystem schema"));
            }
            let (field, configured) = match name {
                "glob" => (&mut schema["description"], &search["globMaxResults"]),
                "grep" => (&mut schema["description"], &search["grepMaxMatches"]),
                "read" => (
                    &mut schema["parameters"]["properties"]["limit"]["description"],
                    &settings["file"]["readLimit"],
                ),
                _ => return Ok(schema),
            };
            let template = field
                .as_str()
                .ok_or_else(|| io::Error::other("missing locked filesystem schema limit"))?;
            *field = json!(template.replace("{limit}", &configured.to_string()));
            Ok(schema)
        })
        .collect()
}

async fn start(worker: &ToolWorker, settings: &Value) -> io::Result<(Arc<Executor>, Vec<Value>)> {
    let started = (std::env::var_os("DSHR_BENCH_FS_STARTUP").as_deref() == Some("1".as_ref()))
        .then(Instant::now);
    let executor = worker.connect().await?;
    let connected = started.map(|_| Instant::now());
    let result = activate_group(&executor, settings, started.is_some()).await;
    if result.is_err() {
        executor.stop().await;
    }
    if let (Some(started), Some(connected), true) = (started, connected, result.is_ok()) {
        let _ = writeln!(
            io::stderr().lock(),
            "DSHR_FS_STARTUP {}",
            json!({
                "connectMs": connected.duration_since(started).as_secs_f64() * 1_000.0,
                "activateMs": connected.elapsed().as_secs_f64() * 1_000.0,
            })
        );
    }
    result.map(|schemas| (executor, schemas))
}

async fn activate_group(
    executor: &Executor,
    settings: &Value,
    benchmark: bool,
) -> io::Result<Vec<Value>> {
    let mut request = settings.clone();
    if benchmark {
        request["benchmark"] = json!(true);
    }
    let schemas = executor
        .request(
            "fs/activate",
            json!({"adapter": ADAPTER, "settings": request}),
        )
        .await?;
    let expected = registered(settings);
    let schemas = schemas
        .as_array()
        .filter(|schemas| {
            schemas.len() == expected.len()
                && expected.into_iter().all(|name| {
                    schemas.iter().any(|schema| {
                        schema["name"] == name
                            && schema["description"].is_string()
                            && schema["parameters"].is_object()
                    })
                })
        })
        .ok_or_else(|| io::Error::other("invalid original filesystem tool schemas"))?;
    Ok(schemas.clone())
}

async fn read_result(
    executor: &Executor,
    request: Value,
    callback: &mut Callback<'_>,
) -> io::Result<Value> {
    let mut response = executor
        .request_payload("fs/execute", request, Some(callback))
        .await?;
    if let Some(result) = response.get_mut("result") {
        return Ok(result.take());
    }
    let id = response["id"]
        .as_u64()
        .ok_or_else(|| io::Error::other("missing filesystem result id"))?;
    let count = response["count"]
        .as_u64()
        .filter(|count| *count > 0)
        .ok_or_else(|| io::Error::other("missing filesystem result part count"))?;
    let mut output = String::new();
    for part in 0..count {
        let chunk = executor
            .request("fs/part", json!({"id": id, "part": part}))
            .await?;
        output.push_str(
            chunk
                .as_str()
                .ok_or_else(|| io::Error::other("invalid filesystem result part"))?,
        );
    }
    serde_json::from_str(&output).map_err(io::Error::from)
}
