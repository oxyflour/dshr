use std::{io, time::Duration};

use super::{Conversation, profile_services::Lease};
use gpui::{Context, Task};
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(test)]
use {
    super::session_export::authenticated_host,
    reqwest::{Client, header},
    url::Url,
};

enum Runner {
    Local(std::sync::Arc<Lease>, Option<String>),
    #[cfg(test)]
    Upstream(Url),
}

#[cfg(test)]
pub(crate) async fn hosted_cordis_inventory(url: &Url, session: &str) -> io::Result<Value> {
    runner_inventory(&Runner::Upstream(url.clone()), session).await
}

async fn runner_inventory(runner: &Runner, session: &str) -> io::Result<Value> {
    let result = call_cordis(runner, "inventory", json!({})).await?;
    inventory_for_session(result, session)
}

async fn call_cordis(runner: &Runner, action: &'static str, args: Value) -> io::Result<Value> {
    let (lease, owner) = match runner {
        Runner::Local(lease, owner) => (lease, owner),
        #[cfg(test)]
        Runner::Upstream(url) => {
            let (client, cookie) = authenticated_host(url).await?;
            return call_host(
                &client,
                url,
                &cookie,
                &format!("dynamicCordisRunner/{action}"),
                args,
            )
            .await;
        }
    };
    // The original remote decorators expose positional service methods.
    // The session argument is an identity granted by the selected Rust view.
    let fields: &[&str] = match action {
        "inventory" => &[],
        "runHostHalf" => &[
            "agentId",
            "pluginId",
            "packageId",
            "mode",
            "requestId",
            "approveFutureVersions",
        ],
        "getClientCode" => &["agentId", "pluginId", "pluginRunId"],
        "stopFromPanel" | "undefineFromPanel" => &["agentId", "pluginId"],
        "settleUserRun" => &["agentId", "pluginId", "resolution"],
        "resolveRequestRun" => &["requestId", "resolution"],
        "invoke" => &["pluginId", "pluginRunId", "method", "args"],
        _ => return Err(io::ErrorKind::PermissionDenied.into()),
    };
    let mut params = Vec::new();
    for &field in fields {
        let value = args.get(field).ok_or(io::ErrorKind::InvalidInput)?;
        params.push(if field == "agentId" {
            if owner.is_none() || value.as_str() != owner.as_deref() {
                return Ok(json!({"ok":false,"error":{"code":"session/not-found"}}));
            }
            json!({"id":value})
        } else {
            value.clone()
        });
    }
    lease.call(action, params).await
}

#[cfg(test)]
async fn call_host(
    client: &Client,
    url: &Url,
    cookie: &header::HeaderValue,
    method: &str,
    args: Value,
) -> io::Result<Value> {
    let address = url
        .join(&format!("/api/{method}"))
        .map_err(io::Error::other)?;
    let mut response: Value = client
        .post(address)
        .timeout(Duration::from_secs(15))
        .header(header::ORIGIN, url.origin().ascii_serialization())
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "type":"client-request", "method":method, "rpcId":"gpui-cordis",
                "payload":{"args":args},
            })
            .to_string(),
        )
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?
        .json()
        .await
        .map_err(io::Error::other)?;
    Ok(response["result"].take())
}

#[cfg(test)]
fn theme_section(described: &Value) -> Option<&Value> {
    if described["ok"] != true {
        return None;
    }
    described["value"]["namespaces"]
        .as_array()?
        .iter()
        .find(|section| section["ns"] == "ui-theme")
}

async fn hosted_cordis_theme(runner: &Runner, edits: Vec<Value>) -> io::Result<Value> {
    let valid = edits.len() <= 7
        && edits.iter().all(|edit| {
            let Some([field]) = edit["path"].as_array().map(Vec::as_slice) else {
                return false;
            };
            edit["op"] == "set"
                && edit.get("value").is_some()
                && matches!(
                    field.as_str(),
                    Some(
                        "preference"
                            | "fontSize"
                            | "codeFontSize"
                            | "terminalFontSize"
                            | "textFontFamily"
                            | "codeFontFamily"
                            | "terminalFontFamily"
                    )
                )
        });
    if !valid {
        return Ok(cordis_unavailable(
            "Cordis 主题操作仅支持现有 ui-theme 字段。",
        ));
    }
    match runner {
        Runner::Local(lease, _) => {
            let mut changes = json!({});
            for edit in edits {
                let key = edit["path"][0]
                    .as_str()
                    .ok_or(io::ErrorKind::InvalidInput)?;
                changes[key] = edit["value"].clone();
            }
            lease
                .configure("ui-theme", "@deepseek-ai/dsh-client-ui-theme", changes)
                .await
        }
        #[cfg(test)]
        Runner::Upstream(url) => upstream_theme(url, edits).await,
    }
}

#[cfg(test)]
async fn upstream_theme(url: &Url, edits: Vec<Value>) -> io::Result<Value> {
    let (client, cookie) = authenticated_host(url).await?;
    let described = call_host(&client, url, &cookie, "settings/describe", json!({})).await?;
    if described["ok"] != true {
        return Ok(described);
    }
    let section = theme_section(&described)
        .ok_or_else(|| io::Error::other("Host 没有报告 ui-theme 设置。"))?;
    if edits.is_empty() {
        return Ok(json!({"ok":true, "value":section["value"]}));
    }
    let mut changed = call_host(
        &client,
        url,
        &cookie,
        "settings/mutate",
        json!({
            "ns":"ui-theme", "expectedRevision":section["revision"], "ops":edits,
        }),
    )
    .await?;
    if changed["ok"] == true {
        Ok(json!({"ok":true, "value":changed["value"]["value"]}))
    } else {
        if let Ok(current) = call_host(&client, url, &cookie, "settings/describe", json!({})).await
            && let Some(section) = theme_section(&current)
        {
            changed["section"] = section["value"].clone();
        }
        Ok(changed)
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum CordisPanelCommand {
    Inventory,
    Stop {
        agent_id: String,
        plugin_id: String,
    },
    Remove {
        agent_id: String,
        plugin_id: String,
    },
    Run {
        agent_id: String,
        plugin_id: String,
        package_id: String,
        mode: CordisRunMode,
    },
    RunClient {
        agent_id: String,
        plugin_id: String,
        package_id: String,
        mode: CordisRunMode,
    },
    Approve {
        request_id: String,
        approve_future_versions: bool,
    },
    ResumeClient {
        request_id: String,
    },
    Decline {
        request_id: String,
    },
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum CordisRunMode {
    Run,
    Update,
}

pub(super) fn cordis_unavailable(message: &str) -> Value {
    json!({"ok":false,"error":{"code":"unavailable", "message":message}})
}

impl CordisPanelCommand {
    fn owner(&self) -> Option<&str> {
        match self {
            Self::Stop { agent_id, .. }
            | Self::Remove { agent_id, .. }
            | Self::Run { agent_id, .. }
            | Self::RunClient { agent_id, .. } => Some(agent_id),
            Self::Inventory
            | Self::Decline { .. }
            | Self::Approve { .. }
            | Self::ResumeClient { .. } => None,
        }
    }

    fn action(&self, rows: &[Value]) -> Option<(&'static str, Value)> {
        let owned_row = |agent_id: &str, plugin_id: &str| {
            rows.iter()
                .find(|row| row["agentId"] == agent_id && row["pluginId"] == plugin_id)
        };
        match self {
            Self::Inventory
            | Self::RunClient { .. }
            | Self::Approve { .. }
            | Self::ResumeClient { .. } => None,
            Self::Stop {
                agent_id,
                plugin_id,
            }
            | Self::Remove {
                agent_id,
                plugin_id,
            } => {
                owned_row(agent_id, plugin_id)?;
                let action = if matches!(self, Self::Stop { .. }) {
                    "stopFromPanel"
                } else {
                    "undefineFromPanel"
                };
                Some((action, json!({"agentId":agent_id,"pluginId":plugin_id})))
            }
            Self::Run {
                agent_id,
                plugin_id,
                package_id,
                mode,
            } => {
                let packages = owned_row(agent_id, plugin_id)?["packages"].as_array()?;
                packages.iter().find(|version| {
                    version["packageId"] == package_id.as_str()
                        && version["hasHostHalf"] == true
                        && version["hasClientHalf"] == false
                })?;
                Some((
                    "runHostHalf",
                    json!({"agentId":agent_id,"pluginId":plugin_id,"packageId":package_id,
                    "mode":mode,"requestId":null,"approveFutureVersions":false}),
                ))
            }
            Self::Decline { request_id } => {
                rows.iter().find(|row| {
                    let latest = &row["latestRun"];
                    latest["status"] == "awaiting-approval"
                        && latest["approvalRequestId"] == request_id.as_str()
                })?;
                Some((
                    "resolveRequestRun",
                    json!({"requestId":request_id,"resolution":{"ok":false,"reason":"rejected"}}),
                ))
            }
        }
    }
}

struct CordisClientPlan<'a> {
    plugin_id: &'a str,
    package_id: &'a str,
    mode: CordisRunMode,
    approval: Option<(&'a str, bool)>,
}

impl CordisPanelCommand {
    fn client_plan<'a>(&'a self, owner: &str, rows: &'a [Value]) -> Option<CordisClientPlan<'a>> {
        let mut owned = rows.iter().filter(|row| row["agentId"] == owner);
        let (row, package_id, mode, approval) = match self {
            Self::RunClient {
                agent_id,
                plugin_id,
                package_id,
                mode,
            } if agent_id == owner => (
                owned.find(|row| row["pluginId"] == plugin_id.as_str())?,
                package_id.as_str(),
                *mode,
                None,
            ),
            Self::Approve { request_id, .. } | Self::ResumeClient { request_id } => {
                let explicit = matches!(self, Self::Approve { .. });
                let row = owned.find(|row| {
                    let attempt = &row["latestRun"];
                    let status = attempt["status"].as_str();
                    let pending = if explicit {
                        status == Some("awaiting-approval")
                    } else {
                        matches!(status, Some("starting-host" | "client-pending"))
                    };
                    pending
                        && attempt["requiresApproval"].as_bool() == Some(explicit)
                        && attempt["approvalRequestId"] == request_id.as_str()
                })?;
                let attempt = &row["latestRun"];
                let mode = match attempt["mode"].as_str()? {
                    "run" => CordisRunMode::Run,
                    "update" => CordisRunMode::Update,
                    _ => return None,
                };
                let future = matches!(
                    self,
                    Self::Approve {
                        approve_future_versions: true,
                        ..
                    }
                );
                (
                    row,
                    attempt["packageId"].as_str()?,
                    mode,
                    Some((request_id.as_str(), future)),
                )
            }
            _ => return None,
        };
        row["packages"]
            .as_array()?
            .iter()
            .find(|pkg| pkg["packageId"] == package_id && pkg["hasClientHalf"] == true)?;
        Some(CordisClientPlan {
            plugin_id: row["pluginId"].as_str()?,
            package_id,
            mode,
            approval,
        })
    }
}

async fn hosted_cordis_panel(runner: &Runner, command: CordisPanelCommand) -> io::Result<Value> {
    let result = call_cordis(runner, "inventory", json!({})).await?;
    if matches!(command, CordisPanelCommand::Inventory) || result["ok"] != true {
        return Ok(result);
    }
    let rows = result["value"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid Cordis inventory response"))?;
    let Some((action, args)) = command.action(rows) else {
        return Ok(cordis_unavailable(
            "Cordis 插件版本或审批请求已更新，或需要 Client 运行时。",
        ));
    };
    call_cordis(runner, action, args).await
}

pub(super) struct CordisClientPort {
    pub(super) worker: async_channel::Sender<Value>,
    pub(super) replies: async_channel::Receiver<Value>,
    pub(super) serial: u64,
    pub(super) request: u64,
}

impl CordisClientPort {
    async fn load(&self, half: Value, theme_settings: Option<Value>) -> io::Result<Value> {
        self.worker
            .try_send(json!({"kind":"cordisClientLoad", "serial":self.serial,
            "request":self.request, "half":half, "themeSettings":theme_settings}))
            .map_err(io::Error::other)?;
        self.replies.recv().await.map_err(io::Error::other)
    }

    fn retract(&self, plugin_id: &str, run_id: &str) {
        let _ = self
            .worker
            .try_send(json!({"kind":"cordisClientRetract", "serial":self.serial,
            "pluginId":plugin_id, "pluginRunId":run_id}));
    }
}

async fn hosted_cordis_client(
    runner: &Runner,
    agent_id: &str,
    command: CordisPanelCommand,
    port: CordisClientPort,
) -> io::Result<Value> {
    let inventory = call_cordis(runner, "inventory", json!({})).await?;
    if inventory["ok"] != true {
        return Ok(inventory);
    }
    let rows = inventory["value"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid Cordis inventory response"))?;
    let Some(CordisClientPlan {
        plugin_id,
        package_id,
        mode,
        approval,
    }) = command.client_plan(agent_id, rows)
    else {
        return Ok(cordis_unavailable(
            "Cordis Client 插件版本或审批请求已更新。",
        ));
    };
    if port.replies.is_closed() {
        return Ok(cordis_unavailable("Cordis Client 所属会话已切换。"));
    }

    let started = call_cordis(
        runner,
        "runHostHalf",
        json!({
            "agentId":agent_id, "pluginId":plugin_id, "packageId":package_id,
            "mode":mode, "requestId":approval.map(|(id, _)| id),
            "approveFutureVersions":approval.is_some_and(|(_, future)| future),
        }),
    )
    .await?;
    if started["ok"] != true {
        return Ok(started);
    }
    if started["value"]["ok"] != true {
        if let Some((request_id, _)) = approval {
            call_cordis(runner, "resolveRequestRun", json!({
                "requestId":request_id,"resolution":{
                    "ok":false,"reason":"host-half-failed","message":started["value"]["message"],
                },
            })).await?;
        }
        return Ok(started);
    }
    let run_id = started["value"]["pluginRunId"]
        .as_str()
        .ok_or_else(|| io::Error::other("missing Cordis run ID"))?;
    let client_result = tokio::time::timeout(Duration::from_secs(12), async {
        let source = call_cordis(
            runner,
            "getClientCode",
            json!({
                "agentId":agent_id, "pluginId":plugin_id, "pluginRunId":run_id,
            }),
        )
        .await?;
        let mut half = source["value"].clone();
        if source["ok"] != true
            || half["pluginId"] != plugin_id
            || half["packageId"] != package_id
            || half["pluginRunId"] != run_id
        {
            return Err(io::Error::other("Cordis Client 源码与已启动的版本不一致。"));
        }
        half["agentId"] = agent_id.into();
        let theme_settings = hosted_cordis_theme(runner, vec![])
            .await
            .ok()
            .filter(|result| result["ok"] == true)
            .map(|result| result["value"].clone());
        port.load(half, theme_settings).await
    })
    .await;
    let mut resolution = match client_result {
        Ok(Ok(result)) if result["ok"] == true && result["pluginRunId"] == run_id => {
            let mut success = json!({"ok":true,"pluginRunId":run_id});
            if let Some(waiting) = result["waitingFor"]
                .as_array()
                .filter(|items| items.iter().all(Value::is_string))
            {
                success["waitingFor"] = json!(waiting);
            }
            success
        }
        other => {
            let message = match other {
                Ok(Ok(result)) => result["message"]
                    .as_str()
                    .unwrap_or("Cordis Client 装载失败。")
                    .to_owned(),
                Ok(Err(error)) => error.to_string(),
                Err(_) => "Cordis Client 装载超时。".into(),
            };
            port.retract(plugin_id, run_id);
            json!({"ok":false,"reason":"client-half-failed","pluginRunId":run_id,"message":message})
        }
    };
    if resolution["ok"] == false
        && let Some(started_here) = started["value"]["startedHere"].as_bool()
    {
        resolution["startedHere"] = started_here.into();
    }
    if let Some((request_id, _)) = approval {
        let settled = call_cordis(
            runner,
            "resolveRequestRun",
            json!({
                "requestId":request_id, "resolution":resolution,
            }),
        )
        .await;
        if resolution["ok"] != true
            || !settled
                .as_ref()
                .is_ok_and(|result| result["ok"] == true && result["value"]["accepted"] == true)
        {
            port.retract(plugin_id, run_id);
        }
        if resolution["ok"] != true {
            return settled.map(|_| {
                cordis_unavailable(
                    resolution["message"]
                        .as_str()
                        .unwrap_or("Cordis Client 装载失败。"),
                )
            });
        }
        return settled;
    }
    let settled = call_cordis(
        runner,
        "settleUserRun",
        json!({
            "agentId":agent_id,"pluginId":plugin_id,"resolution":resolution,
        }),
    )
    .await;
    if !settled
        .as_ref()
        .is_ok_and(|result| result["ok"] == true && result["value"]["ok"] == true)
    {
        port.retract(plugin_id, run_id);
    }
    settled
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CordisInvoke {
    plugin_id: String,
    plugin_run_id: String,
    method: String,
    args: Value,
}

async fn hosted_cordis_invoke(
    runner: &Runner,
    session: &str,
    invoke: CordisInvoke,
) -> io::Result<Value> {
    let inventory = call_cordis(runner, "inventory", json!({})).await?;
    if inventory["ok"] != true {
        return Ok(inventory);
    }
    let CordisInvoke {
        plugin_id,
        plugin_run_id,
        method,
        args,
    } = invoke;
    let is_active = inventory["value"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["agentId"] == session
                && row["pluginId"] == plugin_id
                && row["activeRun"]["pluginRunId"] == plugin_run_id
        })
    });
    if !is_active {
        return Ok(cordis_unavailable(
            "Cordis 插件运行已停止或不属于当前会话。",
        ));
    }
    call_cordis(
        runner,
        "invoke",
        json!({
            "pluginId":plugin_id,"pluginRunId":plugin_run_id,"method":method,"args":args,
        }),
    )
    .await
}

fn inventory_for_session(mut result: Value, session: &str) -> io::Result<Value> {
    if result["ok"] == true {
        result["value"]
            .as_array_mut()
            .ok_or_else(|| io::Error::other("invalid Cordis inventory response"))?
            .retain(|row| row["agentId"] == session);
    }
    Ok(result)
}

#[cfg(test)]
#[test]
fn cordis_inventory_keeps_only_the_selected_session() -> io::Result<()> {
    let owner = json!({"agentId":"owner", "pluginId":"plugin-a", "packages":[]});
    let neighbor = json!({"agentId":"neighbor", "pluginId":"plugin-b", "packages":[]});
    let response = json!({"ok":true,"value":[neighbor, owner]});
    assert_eq!(
        inventory_for_session(response, "owner")?,
        json!({"ok":true,"value":[owner]})
    );
    assert!(inventory_for_session(json!({"ok":true,"value":null}), "owner").is_err());
    let failure = json!({"ok":false, "error":{"code":"unavailable"}});
    assert_eq!(inventory_for_session(failure.clone(), "owner")?, failure);
    Ok(())
}

#[cfg(test)]
#[test]
fn panel_actions_require_the_matching_owner_package_and_pending_request() -> io::Result<()> {
    let rows = [
        json!({"agentId":"owner", "pluginId":"plugin-a", "packages":[
        {"packageId":"host", "hasHostHalf":true, "hasClientHalf":false},
        {"packageId":"client", "hasHostHalf":true, "hasClientHalf":true}],
        "latestRun":{"status":"awaiting-approval", "approvalRequestId":"pending",
            "requiresApproval":true,"packageId":"client","mode":"update"}}),
    ];
    let parse =
        |command| serde_json::from_value::<CordisPanelCommand>(command).map_err(io::Error::other);
    let run = |agent, package| json!({"kind":"run", "agentId":agent, "pluginId":"plugin-a", "packageId":package, "mode":"update"});
    assert_eq!(
        parse(run("owner", "host"))?.action(&rows),
        Some((
            "runHostHalf",
            json!({
                "agentId":"owner", "pluginId":"plugin-a", "packageId":"host", "mode":"update",
                "requestId":null, "approveFutureVersions":false,
            })
        ))
    );
    assert!(parse(run("other", "host"))?.action(&rows).is_none());
    assert!(parse(run("owner", "client"))?.action(&rows).is_none());
    let remove = parse(json!({"kind":"remove", "agentId":"owner", "pluginId":"plugin-a"}))?;
    assert_eq!(
        remove.action(&rows).map(|(method, _)| method),
        Some("undefineFromPanel")
    );
    let stop = parse(json!({"kind":"stop", "agentId":"other", "pluginId":"plugin-a"}))?;
    assert!(stop.action(&rows).is_none());
    let decline = parse(json!({"kind":"decline", "requestId":"pending"}))?;
    assert_eq!(
        decline.action(&rows).map(|(method, _)| method),
        Some("resolveRequestRun")
    );
    let approve =
        parse(json!({"kind":"approve", "requestId":"pending","approveFutureVersions":true}))?;
    let plan = approve
        .client_plan("owner", &rows)
        .expect("owned pending approval");
    assert_eq!(
        (plan.plugin_id, plan.package_id, plan.approval),
        ("plugin-a", "client", Some(("pending", true)))
    );
    assert!(matches!(plan.mode, CordisRunMode::Update));
    assert!(approve.client_plan("other", &rows).is_none());
    let resume = parse(json!({"kind":"resumeClient", "requestId":"pending"}))?;
    assert!(resume.client_plan("owner", &rows).is_none());
    let mut authorized = rows.clone();
    authorized[0]["latestRun"]["status"] = "starting-host".into();
    authorized[0]["latestRun"]["requiresApproval"] = false.into();
    assert_eq!(
        resume
            .client_plan("owner", &authorized)
            .and_then(|plan| plan.approval),
        Some(("pending", false))
    );
    assert!(approve.client_plan("owner", &authorized).is_none());
    let mut settled = rows.clone();
    settled[0]["latestRun"]["status"] = "settled".into();
    assert!(decline.action(&settled).is_none());
    assert!(approve.client_plan("owner", &settled).is_none());
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "uses the locked official Desktop shared Host and needs loopback access"]
fn installed_cordis_panel_mutates_only_the_requested_host_definition() -> io::Result<()> {
    exercise_runner(true)
}

#[cfg(test)]
#[test]
#[ignore = "requires locked Desktop plugin packages"]
fn installed_local_runner_without_desktop_host() -> io::Result<()> {
    exercise_runner(false)
}

#[cfg(test)]
fn exercise_runner(upstream: bool) -> io::Result<()> {
    use std::fs;

    use dshr_agent_core::InteractiveSessions;

    use super::react_host::ReactClient;
    use crate::compatibility_host::{Host, HostEvent, write_snapshot};

    async fn load_fixture(
        url: &Runner,
        session: &str,
        command: CordisPanelCommand,
    ) -> io::Result<(
        Value,
        async_channel::Sender<Value>,
        async_channel::Receiver<io::Result<Value>>,
    )> {
        let (worker, frames) = ReactClient::Tools.open::<Value>()?;
        worker
            .try_send(json!({"kind":"show","serial":1,"session":session,"workspace":"C:/fixture"}))
            .map_err(io::Error::other)?;
        let (reply, replies) = async_channel::bounded(1);
        let transport = worker.clone();
        let pump = async {
            loop {
                let frame = frames.recv().await.map_err(io::Error::other)??;
                match frame["kind"].as_str() {
                    Some("error") => return Err(io::Error::other(frame.to_string())),
                    Some("cordisInventoryRequest") => {
                        let request = frame["request"]
                            .as_u64()
                            .expect("Cordis inventory request ID");
                        let result = runner_inventory(url, session).await?;
                        transport
                            .try_send(super::react_host::request_reply(1, request, result))
                            .map_err(io::Error::other)?;
                    }
                    Some("cordisClientLoaded") if frame["request"] == 7 => {
                        return reply
                            .try_send(frame["result"].clone())
                            .map_err(io::Error::other);
                    }
                    Some("cordisClientInvoke") => {
                        let request = frame["request"].as_u64().expect("Cordis invoke request ID");
                        let result =
                            hosted_cordis_invoke(url, session, serde_json::from_value(frame)?)
                                .await?;
                        transport
                            .try_send(super::react_host::request_reply(1, request, result))
                            .map_err(io::Error::other)?;
                    }
                    _ => {}
                }
            }
        };
        let (started, activation) = tokio::join!(
            hosted_cordis_client(
                url,
                session,
                command,
                CordisClientPort {
                    worker,
                    replies,
                    serial: 1,
                    request: 7
                }
            ),
            tokio::time::timeout(Duration::from_secs(15), pump),
        );
        activation.map_err(io::Error::other)??;
        Ok((started?, transport, frames))
    }

    async fn next_projection_card(
        store: &InteractiveSessions,
        workspace: &std::path::Path,
        url: &Runner,
        worker: &async_channel::Sender<Value>,
        frames: &async_channel::Receiver<io::Result<Value>>,
        label: &str,
    ) -> io::Result<()> {
        let mut visible = Vec::new();
        let mut saw_request = false;
        let waiting = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let frame = frames.recv().await.map_err(io::Error::other)??;
                let result = match frame["kind"].as_str() {
                    Some("error") => return Err(io::Error::other(frame.to_string())),
                    Some("card") if frame["key"] == "projections" => {
                        let mut nodes = vec![&frame["tree"]];
                        visible.clear();
                        while let Some(node) = nodes.pop() {
                            visible.extend(node["text"].as_str().map(str::to_owned));
                            nodes.extend(node["children"].as_array().into_iter().flatten().rev());
                        }
                        if visible.iter().any(|text| text == label) {
                            return Ok(());
                        }
                        continue;
                    }
                    Some("cordisInventoryRequest") => runner_inventory(url, "selected").await?,
                    Some("cordisProjections") => {
                        saw_request = true;
                        store.client_projections(
                            workspace,
                            "selected",
                            &serde_json::from_value::<Vec<String>>(frame["keys"].clone())?,
                            frame["after"].as_i64(),
                            &Default::default(),
                        )?
                    }
                    _ => continue,
                };
                let request = frame["request"].as_u64().expect("projection request ID");
                worker
                    .try_send(super::react_host::request_reply(1, request, result))
                    .map_err(io::Error::other)?;
            }
        })
        .await;
        waiting.map_err(|_| {
            io::Error::other(format!(
                "Waiting for {label}, last card {visible:?}, projection requested: {saw_request}"
            ))
        })?
    }

    let root = tempfile::tempdir()?;
    let home = root.path();
    let workspace = home.join("workspace");
    let profile = home.join("official-desktop/profiles/desktop");
    fs::create_dir_all(&profile)?;
    fs::create_dir(&workspace)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    for session in ["selected", "neighbor"] {
        store.save_draft(&workspace, session)?;
    }
    store.rename(&workspace, "selected", "Projection seed", 160)?;
    let keys = ["title".to_owned(), "events".to_owned(), "cookie".to_owned()];
    let snapshot =
        store.client_projections(&workspace, "selected", &keys, None, &Default::default())?;
    assert_eq!(snapshot["values"], json!({"title":"Projection seed"}));
    assert!(
        store
            .client_projections(
                &workspace,
                "selected",
                &keys,
                snapshot["asOfSeq"].as_i64(),
                &Default::default()
            )?
            .is_null()
    );
    let fixture = home.join("cordis-fixture.mjs");
    let contract = if upstream {
        ""
    } else {
        r#"
  for (const key of ['loader', 'registry', 'tools', 'agents', 'sessions', 'sessionController']) {
    if (ctx[key] !== undefined || ctx.get(key) !== undefined || ctx.root[key] !== undefined) {
      throw Error('Unrequested service visible in extension: ' + key);
    }
  }
  let calls = 0;
  const child = ctx.plugin({ apply: nested => {
    nested.on('fixture/dispose', () => { calls++; });
  } });
  await child;
  ctx.emit('fixture/dispose');
  await child.dispose();
  ctx.emit('fixture/dispose');
  if (calls !== 1) throw Error('Incorrect nested listener lifetime');
  const order = [];
  const parent = ctx.plugin({ apply: outer => {
    outer.plugin({ apply: inner => {
      inner.effect(() => () => { order.push(outer.fiber.state); });
    } });
  } });
  await parent;
  await parent.dispose();
  if (order.length !== 1 || order[0] !== 5 || parent.uid !== null || parent.state !== 4) {
    throw Error('Parent remained active during nested teardown');
  }
"#
    };
    fs::write(&fixture, [r#"
export const inject = ['dynamicCordisRunner'];
export async function apply(ctx) {
"#, contract, r#"
  const define = (sessionId, plugin, name) => ctx.dynamicCordisRunner.define({
    sessionId, plugin, name, purpose: 'Isolated lifecycle fixture',
    code: { host: 'return { apply() {} }' },
  });
  const first = define('selected', { kind: 'new', idPrefix: 'owner' }, 'First version');
  define('selected', { kind: 'existing', pluginId: first.pluginId }, 'Second version');
  ctx.dynamicCordisRunner.define({
    sessionId: 'selected', plugin: { kind: 'existing', pluginId: first.pluginId },
    name: 'Client version', purpose: 'Isolated Client load fixture',
    code: {
      host: 'harness.handle("fixture-increment", args => ({ value: args.value + 1 })); return { apply() {} }',
      client: `return { inject: ['slots', 'timer', 'theme'], async apply(ctx) {
        await ctx.timeout(20);
        ctx.theme.overrideTokens('fixture', { '--fixture-color': { light: '#125533', dark: '#77ddaa' } });
        const output = await host.call('fixture-increment', { value: 41 });
        if (output.value !== 42) throw new Error('unexpected Host reply');
        let registered = false;
        ctx.slots.inject('tool.view.cordis', () => {
          registered = true;
          return ctx.slots.register({ name: 'tool.view.cordis', key: 'self' }, ({ useProjection }) => {
            const title = useProjection('title');
            const plan = useProjection('plan', value => value?.active);
            const todos = useProjection('todos');
            return React.createElement('span', null, title + ' / plan:' + plan + ' / todos:' + todos);
          });
        });
        if (!registered) throw new Error('the stock run card did not declare its business slot');
      } }`,
    },
  });
  for (const [idPrefix, name] of [['other', 'Neighbor decline'], ['review', 'Neighbor approval']]) {
    const review = ctx.dynamicCordisRunner.define({
      sessionId: 'neighbor', plugin: { kind: 'new', idPrefix }, name, purpose: 'Isolated approval fixture',
      code: { client: 'return { apply() {} }' },
    });
    const pending = await ctx.dynamicCordisRunner.run({ id: 'neighbor' }, review.pluginId, review.packageId, 'run');
    if (!pending.ok || pending.status !== 'awaiting-approval') throw new Error('expected a real pending approval');
    if (idPrefix === 'review') {
      const next = ctx.dynamicCordisRunner.define({
        sessionId: 'neighbor', plugin: { kind: 'existing', pluginId: review.pluginId },
        name: 'Neighbor follow-up', purpose: 'Future-version authorization fixture',
        code: { client: 'return { apply() {} }' },
      });
      const approval = ctx.dynamicCordisRunner.inventory().find(row => row.pluginId === review.pluginId).latestRun.approvalRequestId;
      ctx.on('cordis/request-run-resolved', ({ requestId, outcome }) => {
        if (requestId === approval && outcome === 'approved') {
          void ctx.dynamicCordisRunner.run({ id: 'neighbor' }, review.pluginId, next.packageId, 'update');
        }
      });
    }
  }
}
"#].concat())?;
    let fixture =
        Url::from_file_path(fixture).map_err(|_| io::Error::other("invalid fixture path"))?;
    fs::write(
        profile.join("cordis.patch.yml"),
        serde_json::to_vec(&json!([
            {"insert":[{"id":"cordis-fixture", "name":fixture.as_str()}]},
        ]))?,
    )?;
    let comparison = if upstream {
        let (host, updates) = Host::upstream_runner(home.to_owned())?;
        match updates.recv_blocking().map_err(io::Error::other)? {
            HostEvent::Ready { url, files } => Some((host, url, files)),
            HostEvent::Closed(Err(error)) => return Err(error),
            _ => return Err(io::Error::other("upstream runner did not become ready")),
        }
    } else {
        None
    };
    let attach = |id: &str| -> io::Result<Option<Url>> {
        let Some((_, address, files)) = &comparison else {
            return Ok(None);
        };
        let log = store.committed_log(&workspace, id)?;
        write_snapshot(&log, &files.path().join("host-sessions"))?;
        Ok(Some(address.clone()))
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        use crate::ui_preferences::{Appearance, UiPreferences};

        let services = super::profile_services::Services::default();
        let url = match &comparison {
            Some((_, address, _)) => Runner::Upstream(address.clone()),
            None => Runner::Local(services.acquire(home, &crate::compatibility_host::desktop_installation()?).await?, None),
        };
        let edit = |field: &str, value: Value| json!({"op":"set","path":[field],"value":value});
        let baseline = hosted_cordis_theme(&url, vec![]).await?;
        assert_eq!(baseline["value"]["preference"], "system");
        assert_eq!(baseline["value"]["fontSize"], 14);
        let changed = hosted_cordis_theme(&url, vec![
            edit("preference", json!("dark")), edit("fontSize", json!(18)),
            edit("codeFontSize", json!(13)), edit("textFontFamily", json!("\"Test Face\"")),
        ]).await?;
        assert_eq!(changed["ok"], true, "original theme update: {changed}");
        assert_eq!(changed["value"]["codeFontSize"], 13);
        assert_eq!(changed["value"]["textFontFamily"], "\"Test Face\"");
        let preferences = UiPreferences::load(home)?;
        assert_eq!(preferences.appearance, Appearance::Dark);
        assert_eq!(preferences.conversation_font_size, 18);
        let rejected = hosted_cordis_theme(&url, vec![edit("fontSize", json!(200))]).await?;
        assert_eq!(rejected["ok"], false);
        assert_eq!(rejected["section"], changed["value"]);
        let foreign = hosted_cordis_theme(&url, vec![edit("defaultPreset", json!("workspace-write"))]).await?;
        assert_eq!(foreign["ok"], false);
        assert_eq!(hosted_cordis_theme(&url, vec![]).await?["value"], changed["value"]);

        let inventory = || hosted_cordis_panel(&url, CordisPanelCommand::Inventory);
        let initial = inventory().await?;
        assert_eq!(initial["ok"], true, "original Cordis inventory: {initial}");
        let rows = initial["value"].as_array().expect("original inventory rows");
        assert_eq!(rows.len(), 3);
        let own = rows.iter().find(|row| row["agentId"] == "selected").expect("owner row");
        let neighbor = rows.iter().find(|row| row["packages"][0]["name"] == "Neighbor decline").expect("decline row");
        let review = rows.iter().find(|row| row["packages"][0]["name"] == "Neighbor approval").expect("approval row");
        let plugin_id = own["pluginId"].as_str().expect("Host plugin ID").to_owned();
        let packages = own["packages"].as_array().expect("immutable versions");
        assert_eq!(packages.len(), 3);
        let run = |index: usize, mode| CordisPanelCommand::Run {
            agent_id: "selected".into(), plugin_id: plugin_id.clone(),
            package_id: packages[index]["packageId"].as_str().expect("Host package ID").into(), mode,
        };
        let stale = hosted_cordis_panel(&url, CordisPanelCommand::Remove {
            agent_id: "neighbor".into(), plugin_id: plugin_id.clone(),
        }).await?;
        assert_eq!(stale["ok"], false, "foreign owner must fail: {stale}");
        let unbound = hosted_cordis_panel(&url, run(0, CordisRunMode::Run)).await?;
        assert_eq!(unbound["error"]["code"], "session/not-found", "unbound Host action: {unbound}");
        let url = match attach("selected")? {
            Some(address) => Runner::Upstream(address),
            None => Runner::Local(services.acquire(home, &crate::compatibility_host::desktop_installation()?).await?, Some("selected".into())),
        };
        for (index, mode) in [(0, CordisRunMode::Run), (1, CordisRunMode::Update)] {
            let result = hosted_cordis_panel(&url, run(index, mode)).await?;
            assert_eq!(result["value"]["ok"], true, "original Host activation: {result}");
            let listed = runner_inventory(&url, "selected").await?;
            assert_eq!(listed["value"][0]["currentPackageId"], packages[index]["packageId"]);
            assert_eq!(listed["value"][0]["activeRun"]["pluginRunId"], result["value"]["pluginRunId"]);
        }

        let client_package = packages[2]["packageId"].as_str().expect("Client package ID");
        let (started, worker, frames) = load_fixture(&url, "selected", CordisPanelCommand::RunClient {
            agent_id: "selected".into(), plugin_id: plugin_id.clone(),
            package_id: client_package.into(), mode: CordisRunMode::Update,
        }).await?;
        assert_eq!(started["value"]["ok"], true, "original Client settlement: {started}");
        let activated = runner_inventory(&url, "selected").await?;
        assert_eq!(activated["value"][0]["currentPackageId"], client_package);
        assert_eq!(activated["value"][0]["latestRun"]["client"]["status"], "running");
        let run_id = activated["value"][0]["activeRun"]["pluginRunId"].as_str().expect("Client run ID");
        let args = json!({"pluginId":plugin_id,"packageId":client_package,"mode":"run"}).to_string();
        worker.try_send(json!({"kind":"upsert","serial":1,"card":{"key":"projections","block":{
            "kind":"tool-result","name":"cordis_run","callId":"projection-run","seq":5,"argsRaw":args,
            "subCalls":[],"isError":false,"call":{"name":"cordis_run","argsRaw":args},"content":[],
            "meta":{"pluginId":plugin_id,"packageId":client_package,"pluginRunId":run_id},
        }}})).map_err(io::Error::other)?;
        next_projection_card(&store, &workspace, &url, &worker, &frames, "Projection seed / plan:false / todos:null").await?;
        store.rename(&workspace, "selected", "Projection updated", 160)?;
        next_projection_card(&store, &workspace, &url, &worker, &frames, "Projection updated / plan:false / todos:null").await?;
        drop(worker);
        drop(frames);
        let call = |run: &str| CordisInvoke { plugin_id: plugin_id.clone(), plugin_run_id: run.into(),
            method: "fixture-increment".into(), args: json!({"value":19}) };
        assert_eq!(hosted_cordis_invoke(&url, "selected", call(run_id)).await?["value"], json!({"ok":true,"value":{"value":20}}));
        assert_eq!(hosted_cordis_invoke(&url, "neighbor", call(run_id)).await?["ok"], false);
        assert_eq!(hosted_cordis_invoke(&url, "selected", call("stale")).await?["ok"], false);

        let neighbor_host = attach("neighbor")?;
        let stopped = hosted_cordis_panel(&url, CordisPanelCommand::Stop {
            agent_id: "selected".into(), plugin_id: plugin_id.clone(),
        }).await?;
        assert_eq!(stopped["value"]["ok"], true, "original Host stop: {stopped}");
        let listed = runner_inventory(&url, "selected").await?;
        assert!(listed["value"][0]["activeRun"].is_null());
        assert_eq!(listed["value"][0]["packages"].as_array(), Some(packages));
        let removed = hosted_cordis_panel(&url, CordisPanelCommand::Remove {
            agent_id: "selected".into(), plugin_id,
        }).await?;
        assert_eq!(removed["value"]["ok"], true, "original Host removal: {removed}");
        assert_eq!(inventory().await?["value"], json!([neighbor, review]));
        let request_id = neighbor["latestRun"]["approvalRequestId"].as_str().expect("Host approval ID");
        let decline = || CordisPanelCommand::Decline { request_id: request_id.into() };
        let declined = hosted_cordis_panel(&url, decline()).await?;
        assert_eq!(declined["value"]["accepted"], true, "original Host decline: {declined}");
        let final_inventory = inventory().await?;
        assert_eq!(final_inventory["value"][0]["latestRun"]["status"], "rejected");
        assert!(final_inventory["value"][0]["activeRun"].is_null());
        assert_eq!(hosted_cordis_panel(&url, decline()).await?["ok"], false);
        let request_id = review["latestRun"]["approvalRequestId"].as_str().expect("pending approval ID");
        let url = match neighbor_host {
            Some(address) => Runner::Upstream(address),
            None => Runner::Local(services.acquire(home, &crate::compatibility_host::desktop_installation()?).await?, Some("neighbor".into())),
        };
        let (approved, _, _) = load_fixture(&url, "neighbor", CordisPanelCommand::Approve {
            request_id: request_id.into(), approve_future_versions: true,
        }).await?;
        assert_eq!(approved["value"]["accepted"], true, "original Host approval: {approved}");
        let after_approval = inventory().await?;
        let approved_row = after_approval["value"].as_array().expect("final rows").iter()
            .find(|row| row["pluginId"] == review["pluginId"]).expect("approved row");
        assert_eq!(approved_row["currentPackageId"], review["packages"][0]["packageId"]);
        assert_eq!(approved_row["latestRun"]["requiresApproval"], false);
        assert_eq!(approved_row["latestRun"]["status"], "starting-host");
        let next_request = approved_row["latestRun"]["approvalRequestId"].as_str().expect("authorized update ID");
        let (resumed, _, _) = load_fixture(&url, "neighbor", CordisPanelCommand::ResumeClient { request_id: next_request.into() }).await?;
        assert_eq!(resumed["value"]["accepted"], true, "original Host authorized version update: {resumed}");
        let final_inventory = inventory().await?;
        let updated = final_inventory["value"].as_array().expect("final rows").iter()
            .find(|row| row["pluginId"] == review["pluginId"]).expect("updated row");
        assert_eq!(updated["currentPackageId"], review["packages"][1]["packageId"]);
        assert_eq!(updated["latestRun"]["client"]["status"], "running");
        if let Runner::Local(lease, _) = &url {
            assert!(lease.call("define", vec![]).await.is_err());
            let file = fixture.to_file_path().unwrap();
            let source = fs::read(&file)?;
            fs::write(&file, "export function apply() {}")?;
            assert!(runner_inventory(&url, "neighbor").await.is_err());
            fs::write(&file, source)?;
            assert!(runner_inventory(&url, "neighbor").await.is_err());
        }
        Ok::<_, io::Error>(())
    })?;
    if let Some((host, _, _)) = comparison {
        let done = host.completion();
        drop(host);
        let _ = done.recv_blocking();
    }
    Ok(())
}

impl Conversation {
    pub(super) fn request_cordis_theme(
        &mut self,
        edits: Vec<Value>,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Value>>> {
        let home = self.data_home.as_ref().ok()?.clone();
        let changed = !edits.is_empty();
        let work = self.request_cordis(cx, |runner| async move {
            hosted_cordis_theme(&runner, edits).await
        })?;
        Some(cx.spawn(async move |view, cx| {
            let result = work.await?;
            if changed && result["ok"] == true {
                let settings = cx
                    .background_executor()
                    .spawn(async move { crate::ui_preferences::UiPreferences::load(&home) })
                    .await
                    .ok()?;
                view.update(cx, |this, cx| this.apply_ui_preferences(settings, cx))
                    .ok()?;
            }
            Some(result)
        }))
    }

    fn empty_runner(&self) -> bool {
        self.data_home
            .as_ref()
            .is_ok_and(|home| self.profile_services.empty(home))
    }

    pub(super) fn request_cordis_inventory(
        &mut self,
        session: String,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Value>>> {
        if self.empty_runner() {
            return Some(Task::ready(Some(json!({"ok":true,"value":[]}))));
        }
        self.request_cordis(cx, |runner| async move {
            runner_inventory(&runner, &session).await
        })
    }

    pub(super) fn request_cordis_invoke(
        &mut self,
        session: String,
        invoke: CordisInvoke,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Value>>> {
        if self.selected_scope()?.1 != session {
            return None;
        }
        self.request_cordis(cx, |runner| async move {
            hosted_cordis_invoke(&runner, &session, invoke).await
        })
    }

    pub(super) fn request_cordis_panel(
        &mut self,
        command: CordisPanelCommand,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Value>>> {
        if matches!(command, CordisPanelCommand::Inventory) && self.empty_runner() {
            return Some(Task::ready(Some(json!({"ok":true,"value":[]}))));
        }
        if matches!(
            command,
            CordisPanelCommand::RunClient { .. }
                | CordisPanelCommand::Approve { .. }
                | CordisPanelCommand::ResumeClient { .. }
        ) {
            let (_, owner) = self.selected_scope()?;
            if command.owner().is_some_and(|agent_id| agent_id != owner) {
                return None;
            }
            let port = self.cordis_client_port(&owner)?;
            return self.request_cordis(cx, |runner| async move {
                hosted_cordis_client(&runner, &owner, command, port).await
            });
        }
        self.request_cordis(cx, |runner| async move {
            hosted_cordis_panel(&runner, command).await
        })
    }

    fn request_cordis<F, Fut>(&self, cx: &mut Context<Self>, run: F) -> Option<Task<Option<Value>>>
    where
        F: FnOnce(Runner) -> Fut + Send + 'static,
        Fut: Future<Output = io::Result<Value>>,
    {
        let services = self.profile_services.clone();
        let owner = self.selected_scope().map(|(_, id)| id);
        let home = self.data_home.as_ref().ok()?.clone();
        Some(cx.background_executor().spawn(async move {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            let result = runtime.block_on(async move {
                let lease = services
                    .acquire(&home, &crate::compatibility_host::desktop_installation()?)
                    .await?;
                run(Runner::Local(lease, owner)).await
            });
            Some(result.unwrap_or_else(|error| cordis_unavailable(&error.to_string())))
        }))
    }
}
