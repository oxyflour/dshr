use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dshr_agent_core::{
    Cancellation, Session, SessionLocation, ToolCall, ToolDefinition, ToolFailure, ToolReply,
};
use dshr_plugin_host::{
    Dependency, PluginHost, TitleChange, TitleProviderSettings, TitleSettings, ToolChainSettings,
    ToolWorker,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(8);

pub struct ToolBridge<'a> {
    runtime: &'a tokio::runtime::Runtime,
    host: PluginHost,
    allow_parallel: bool,
}

impl<'a> ToolBridge<'a> {
    pub fn open(
        runtime: &'a tokio::runtime::Runtime,
        worker: Arc<ToolWorker>,
        mut settings: ToolChainSettings,
    ) -> io::Result<(Self, ToolDefinition)> {
        let allow_parallel = settings.allow_parallel();
        let deferred_schema = settings.defer_activation(worker.installation())?;
        let mut host = PluginHost::with_tool_worker(crate::runtime::root(), worker);
        let schema = runtime.block_on(async {
            host.set_dependency(Dependency::Sessions, true).await?;
            host.set_dependency(Dependency::Projections, true).await?;
            host.mount_tool_chain(settings).await?;
            if let Some(schema) = deferred_schema {
                Ok(schema)
            } else {
                host.connect().await?;
                host.tool_schema().await
            }
        });
        let schema = match schema {
            Ok(schema) => schema,
            Err(error) => {
                let _ = runtime.block_on(host.shutdown());
                return Err(error);
            }
        };
        let definition = crate::todo::definition(schema)?;
        Ok((
            Self {
                runtime,
                host,
                allow_parallel,
            },
            definition,
        ))
    }

    pub fn execute(
        &mut self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        let allow_parallel = self.allow_parallel;
        let mut reply = self.runtime.block_on(async {
            tokio::select! {
                result = async {
                    let prepared = self.host.prepare_todo(session.shared_header(), session.events(), &call.id, &call.arguments).await?;
                    self.host.execute_todo(prepared, |start, events| {
                        session.commit_todo_checkpoint(start, events, &call.id, allow_parallel)
                    }).await
                } => result,
                () = cancellation.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "tool execution cancelled")),
            }
        })?;
        decode_tool_reply(reply["result"].take(), "todo_write")
    }

    pub fn shutdown(self) -> io::Result<()> {
        self.runtime.block_on(self.host.shutdown())
    }
}

pub(crate) fn decode_tool_reply(mut result: Value, name: &str) -> io::Result<ToolReply> {
    let text = result["content"]
        .as_array()
        .and_then(|content| {
            content
                .iter()
                .map(|block| {
                    (block["type"] == "text")
                        .then(|| block["text"].as_str())
                        .flatten()
                })
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| invalid(&format!("expected a text result from {name}")))?
        .join("\n");
    result["content"] = json!([{"type":"text", "text": text}]);
    decode_projected_tool_reply(result)
}

pub(crate) fn decode_projected_tool_reply(mut result: Value) -> io::Result<ToolReply> {
    let Value::Array(content) = result["content"].take() else {
        return Err(invalid("missing projected tool content"));
    };
    let error = (result["isError"] == true).then(|| ToolFailure {
        name: result["error"]["info"]["name"]
            .as_str()
            .unwrap_or("ToolExecutionError")
            .to_owned(),
        code: result["error"]["info"]["code"]
            .as_str()
            .unwrap_or("TOOL_EXECUTION_FAILED")
            .to_owned(),
    });
    let meta = result.get_mut("meta").map(Value::take);
    Ok(ToolReply {
        content,
        error,
        meta,
    })
}

pub fn profile(mut args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let mut installation = None;
    let mut home = std::env::var_os("DSH_HOME").map(PathBuf::from);
    let mut name = String::from("headless");
    let mut overlays = Vec::new();
    let mut defaults_only = false;
    let mut settings = false;
    let mut edits = None;
    let mut plugin_operation = None;
    while let Some(flag) = args.next() {
        let argument = || invalid(&format!("missing value for {}", flag.to_string_lossy()));
        match flag.to_str() {
            Some("--dsh-install") => {
                installation = Some(PathBuf::from(args.next().ok_or_else(argument)?))
            }
            Some("--dsh-home") => home = Some(PathBuf::from(args.next().ok_or_else(argument)?)),
            Some("--profile") => {
                name = args
                    .next()
                    .ok_or_else(argument)?
                    .into_string()
                    .map_err(|_| invalid("profile name must be Unicode"))?
            }
            Some("--patch") => overlays.push(PathBuf::from(args.next().ok_or_else(argument)?)),
            Some("--dump-default-config") => defaults_only = true,
            Some("--settings") => settings = true,
            Some("--edit-settings") => {
                edits = Some(PathBuf::from(args.next().ok_or_else(argument)?))
            }
            Some(
                option @ ("--plugins" | "--bundles" | "--set-plugin" | "--set-bundle"
                | "--install-bundle" | "--update-bundle" | "--remove-bundle"),
            ) => {
                if plugin_operation.is_some() {
                    return Err(invalid("choose one plugin management operation"));
                }
                plugin_operation = Some(match option {
                    "--plugins" => PluginOperation::Plugins,
                    "--bundles" => PluginOperation::Bundles,
                    "--install-bundle" => PluginOperation::InstallBundle {
                        spec: profile_operation_value(&mut args, "bundle installation spec")?,
                    },
                    "--update-bundle" => PluginOperation::UpdateBundle {
                        target: profile_operation_value(&mut args, "bundle name")?,
                        version: profile_operation_value(&mut args, "bundle version")?,
                    },
                    "--remove-bundle" => PluginOperation::RemoveBundle {
                        target: profile_operation_value(&mut args, "bundle name")?,
                    },
                    _ => {
                        let target = profile_operation_value(&mut args, "plugin or bundle target")?;
                        let enabled = match args.next().as_deref().and_then(|state| state.to_str())
                        {
                            Some("enabled") => true,
                            Some("disabled") => false,
                            _ => {
                                return Err(invalid(
                                    "plugin or bundle state must be enabled or disabled",
                                ));
                            }
                        };
                        if option == "--set-plugin" {
                            PluginOperation::SetPlugin { target, enabled }
                        } else {
                            PluginOperation::SetBundle { target, enabled }
                        }
                    }
                });
            }
            _ => {
                return Err(invalid(&format!(
                    "unknown profile option {}",
                    flag.to_string_lossy()
                )));
            }
        }
    }
    let installation = installation.ok_or_else(|| invalid("profile requires --dsh-install DIR"))?;
    if plugin_operation.is_some() && (settings || edits.is_some()) {
        return Err(invalid(
            "choose settings or plugin management for this command",
        ));
    }
    if settings || edits.is_some() || plugin_operation.is_some() {
        if defaults_only {
            return Err(invalid(
                "profile administration requires an initialized profile",
            ));
        }
        let edit = edits.as_deref().map(SettingsEdit::read).transpose()?;
        return run_profile_admin(
            &installation,
            home.as_deref(),
            &name,
            &overlays,
            edit,
            plugin_operation,
        );
    }
    let plan = dshr_plugin_host::profile::resolve(
        &installation,
        home.as_deref(),
        &name,
        &overlays,
        defaults_only,
    )?;
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &plan)?;
    writeln!(output)?;
    Ok(ExitCode::SUCCESS)
}

fn profile_operation_value(
    args: &mut impl Iterator<Item = OsString>,
    label: &str,
) -> io::Result<String> {
    args.next()
        .and_then(|value| value.into_string().ok())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid(&format!("expected a nonempty {label}")))
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum PluginOperation {
    Plugins,
    Bundles,
    SetPlugin { target: String, enabled: bool },
    SetBundle { target: String, enabled: bool },
    InstallBundle { spec: String },
    UpdateBundle { target: String, version: String },
    RemoveBundle { target: String },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsEdit {
    namespace: String,
    revision: String,
    operations: Vec<SettingOperation>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum SettingOperation {
    Set { path: Vec<String>, value: Value },
    Unset { path: Vec<String> },
}

impl SettingsEdit {
    fn read(path: &Path) -> io::Result<Self> {
        let bytes = std::fs::read(path)?;
        let contents = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let edit: Self = serde_json::from_slice(contents).map_err(|error| {
            invalid(&format!(
                "invalid settings edit at line {}, column {}",
                error.line(),
                error.column()
            ))
        })?;
        if edit.namespace.is_empty()
            || edit.revision.len() != 64
            || !edit.revision.bytes().all(|byte| byte.is_ascii_hexdigit())
            || edit.operations.is_empty()
        {
            return Err(invalid(
                "settings edit requires a namespace, revision, and operations",
            ));
        }
        if edit.operations.iter().any(|operation| match operation {
            SettingOperation::Set { path, .. } | SettingOperation::Unset { path } => {
                path.is_empty()
            }
        }) {
            return Err(invalid("settings edits require a nonempty field path"));
        }
        Ok(edit)
    }
}

fn run_profile_admin(
    installation: &Path,
    home: Option<&Path>,
    name: &str,
    overlays: &[PathBuf],
    edit: Option<SettingsEdit>,
    plugin_operation: Option<PluginOperation>,
) -> io::Result<ExitCode> {
    let home = home.map(std::path::absolute).transpose()?;
    let overlays = overlays
        .iter()
        .map(std::path::absolute)
        .collect::<io::Result<Vec<_>>>()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(dshr_plugin_host::execute_profile_admin(
        installation,
        home.as_deref(),
        json!({"name":name,"overlays":overlays,"edit":edit,"pluginOperation":plugin_operation}),
    ))?;
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &result)?;
    writeln!(output)?;
    Ok(if result["ok"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

pub fn title(
    installation: &Path,
    location: SessionLocation,
    change: Option<TitleChange<'_>>,
    settings: TitleSettings,
    provider: Option<&TitleProviderSettings>,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let mut host = match provider {
            Some(provider) => {
                PluginHost::for_title_provider(crate::runtime::root(), installation, provider)
            }
            None => PluginHost::new(crate::runtime::root(), installation, TIMEOUT),
        };
        let result = async {
            for dependency in Dependency::ALL {
                host.set_dependency(dependency, true).await?;
            }
            host.mount_title_configured(settings).await?;
            host.connect().await?;
            if let Some(change) = change {
                let mut session = Session::open_existing(location)?;
                let snapshot = json!({"header": session.header(), "events": session.events()});
                let mut reply = if let Some(provider) = provider {
                    let operation_start = session.events().len();
                    host.refresh_title_with_provider(snapshot, provider, |start, events| {
                        session.commit_title_provider_checkpoint(
                            start,
                            events,
                            operation_start,
                            settings.max_title_bytes(),
                            provider,
                        )
                    })
                    .await?
                } else {
                    host.change_title(snapshot, change, |start, events| {
                        session.commit_title_checkpoint(
                            start,
                            events,
                            change,
                            settings.max_title_bytes(),
                        )
                    })
                    .await?
                };
                Ok(reply["title"].take())
            } else {
                let snapshot = location.read()?;
                let mut reply = host.title(snapshot.header(), snapshot.events()).await?;
                Ok(reply["title"].take())
            }
        }
        .await;
        let shutdown = host.shutdown().await;
        result.and_then(|result| shutdown.map(|()| result))
    })?;
    println!("{result}");
    Ok(())
}

pub fn control(mut args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let installation = args
        .next()
        .map(PathBuf::from)
        .filter(|_| args.next().is_none())
        .ok_or_else(|| invalid("usage: dshr plugins DSH_INSTALL_DIR"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut host = PluginHost::new(crate::runtime::root(), &installation, TIMEOUT);
        let result = control_loop(&mut host).await;
        let shutdown = host.shutdown().await;
        result.and(shutdown)
    })?;
    Ok(ExitCode::SUCCESS)
}

async fn control_loop(host: &mut PluginHost) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let id = &request["id"];
        let reply = match dispatch(host, &request).await {
            Ok(result) => json!({"id": id, "ok": true, "result": result}),
            Err(error) => json!({"id": id, "ok": false, "error": error.to_string()}),
        };
        writeln!(stdout, "{reply}")?;
        stdout.flush()?;
    }
    Ok(())
}

async fn dispatch(host: &mut PluginHost, request: &Value) -> io::Result<Value> {
    match request["operation"].as_str() {
        Some("connect") => host.connect().await?,
        Some("mount-title") => host.mount_title().await?,
        Some("unmount-title") => host.unmount_title().await?,
        Some("mount-tools") => host.mount_tool_chain(ToolChainSettings::default()).await?,
        Some("unmount-tools") => host.unmount_tool_chain().await?,
        Some("tool-schema") => return host.tool_schema().await,
        Some("status") => (),
        Some("set-dependency") => {
            let dependency = Dependency::ALL
                .into_iter()
                .find(|dependency| request["service"] == dependency.name())
                .ok_or_else(|| invalid("unknown DSH dependency"))?;
            let enabled = request["enabled"]
                .as_bool()
                .ok_or_else(|| invalid("enabled must be boolean"))?;
            host.set_dependency(dependency, enabled).await?;
        }
        Some("probe-title") => {
            let prompt = request["prompt"]
                .as_str()
                .ok_or_else(|| invalid("prompt must be text"))?;
            return host.probe_title(prompt).await;
        }
        _ => return Err(invalid("unknown plugin host operation")),
    }
    host.status().await
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
