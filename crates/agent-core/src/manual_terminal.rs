//! Manual terminal access. Only a user action can request an installed shell.
//! Agent tools do not use this API or inherit its interactive permissions.
use dshr_plugin_host::session_remote::{Connection, Endpoint, Identity, Scope, Services};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::sync::mpsc;

#[derive(Clone, PartialEq)]
pub struct Selection {
    pub generation: u64,
    pub session: String,
    pub workspace: PathBuf,
    pub current: Option<PathBuf>,
}

pub enum Action {
    Open,
    Create(Option<String>),
    Select(String),
    Rename(String),
    Close,
    Input(String),
    Resize(u16, u16),
    Hide,
}

pub struct Request(pub Selection, pub Action);
pub enum Update {
    Catalog {
        shells: Vec<(String, String)>,
        tabs: Vec<(String, String)>,
        selected: Option<String>,
    },
    Frame(Value),
    Error(String),
}

fn endpoint(method: &'static str, identity: Identity) -> Endpoint {
    Endpoint {
        service: "terminalController",
        method,
        identity,
    }
}

fn checked(value: Value) -> io::Result<Value> {
    if value["ok"] != true {
        return Err(io::Error::other(
            value["error"]["message"].as_str().unwrap_or("终端请求失败"),
        ));
    }
    Ok(value["value"].clone())
}

fn pairs(value: Value, key: &str, label: &str) -> io::Result<Vec<(String, String)>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    value
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|row| {
            Ok((
                row[key].as_str().ok_or_else(invalid)?.to_owned(),
                row[label].as_str().ok_or_else(invalid)?.to_owned(),
            ))
        })
        .collect()
}

#[derive(Default)]
struct Panel {
    active: Option<Selection>,
    selected: Option<(Selection, String)>,
    stream: Option<Connection>,
    sequence: u64,
    shells: Vec<(String, String)>,
}

impl Panel {
    async fn disconnect(&mut self) {
        if let Some(channel) = self.stream.take() {
            channel.stream.cancel().await;
        }
    }

    async fn next(&mut self) -> io::Result<Option<Value>> {
        match &mut self.stream {
            Some(connection) => connection.stream.next().await,
            None => std::future::pending().await,
        }
    }

    async fn apply(
        &mut self,
        services: &Services,
        owner: Selection,
        action: Action,
    ) -> io::Result<Option<Update>> {
        use Action::*;
        use Identity::*;
        if !matches!(action, Open)
            && self.active.as_ref().is_none_or(|s| {
                s.generation != owner.generation
                    || s.session != owner.session
                    || s.workspace != owner.workspace
            })
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let previous = self
            .selected
            .as_ref()
            .filter(|(scope, _)| {
                scope.session == owner.session && scope.workspace == owner.workspace
            })
            .map(|(_, id)| id.clone());
        if matches!(action, Hide) {
            self.active = None;
            if previous.is_some() {
                self.disconnect().await;
            }
            return Ok(None);
        }
        if matches!(action, Input(_) | Resize(..)) {
            let channel = self
                .stream
                .as_ref()
                .filter(|_| previous.is_some())
                .ok_or(io::ErrorKind::NotConnected)?;
            self.sequence += 1;
            let sequence = self.sequence;
            let item = match action {
                Input(data) => json!({"type":"write","sequence":sequence,"data":data,"typed":true}),
                Resize(cols, rows) => {
                    json!({"type":"resize","sequence":sequence,"cols":cols,"rows":rows})
                }
                _ => unreachable!(),
            };
            channel.send(item).await?;
            return Ok(None);
        }
        let cwd = owner
            .current
            .as_deref()
            .filter(|p| p.is_absolute() && p.is_dir())
            .unwrap_or(&owner.workspace);
        let scope = Scope {
            id: &owner.session,
            workspace: &owner.workspace,
            cwd,
        };
        let mut selected = previous;
        if matches!(action, Open) {
            self.active = None;
            self.disconnect().await;
            self.shells = pairs(
                checked(
                    services
                        .call(&scope, endpoint("shells", Agent), vec![])
                        .await?,
                )?,
                "path",
                "name",
            )?;
        }
        match action {
            Create(shell) => {
                if !cwd.is_dir() {
                    return Err(io::ErrorKind::NotFound.into());
                }
                let id = crate::new_id()?;
                let mut request = json!({"id":id,"cols":80,"rows":24});
                if let Some(path) = shell {
                    if !self.shells.iter().any(|(p, _)| *p == path) {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    request["shellPath"] = json!(path);
                }
                checked(
                    services
                        .call(&scope, endpoint("create", Agent), vec![request])
                        .await?,
                )?;
                selected = Some(id);
            }
            Select(id) => selected = Some(id),
            Rename(title) if !title.trim().is_empty() => {
                let id = selected.as_ref().ok_or(io::ErrorKind::NotFound)?;
                checked(
                    services
                        .call(
                            &scope,
                            endpoint("rename", Agent),
                            vec![json!(id), json!(title)],
                        )
                        .await?,
                )?;
            }
            Close => {
                let id = selected.take().ok_or(io::ErrorKind::NotFound)?;
                checked(
                    services
                        .call(&scope, endpoint("close", Agent), vec![json!(id)])
                        .await?,
                )?;
            }
            _ => {}
        }
        let tabs = pairs(
            checked(services.call(&scope, endpoint("list", Id), vec![]).await?)?,
            "id",
            "title",
        )?;
        let selected = selected
            .filter(|id| tabs.iter().any(|(key, _)| key == id))
            .or_else(|| tabs.first().map(|(id, _)| id.clone()));
        if self.stream.is_none()
            || self.selected.as_ref().map(|(s, id)| (&s.session, id))
                != selected.as_ref().map(|id| (&owner.session, id))
        {
            self.disconnect().await;
            self.sequence = 0;
            if let Some(id) = &selected {
                self.stream =
                    Some(services.connect(&scope, endpoint("attach", Agent), vec![json!(id)])?);
            }
        }
        self.active = Some(owner.clone());
        self.selected = selected.clone().map(|id| (owner, id));
        Ok(Some(Update::Catalog {
            shells: self.shells.clone(),
            tabs,
            selected,
        }))
    }
}

/// Lifetime follows the desktop, including periods when a retained shell is hidden.
pub async fn serve(
    exe: &Path,
    home: &Path,
    mut requests: mpsc::Receiver<Request>,
    updates: mpsc::Sender<(Selection, Update)>,
) -> io::Result<()> {
    let services =
        Services::open(crate::plugin_runtime(), exe, home, &["terminalController"]).await?;
    let mut panel = Panel::default();
    loop {
        let event = tokio::select! {
            item = requests.recv() => {
                let Some(Request(owner, action)) = item else {break};
                match panel.apply(&services, owner.clone(), action).await {
                    Ok(None) => continue,
                    Ok(Some(event)) => (owner,event),
                    Err(e) => (owner,Update::Error(e.to_string())),
                }
            }
            item = panel.next() => {
                let owner = panel.selected.as_ref().unwrap().0.clone();
                match item {
                    Ok(Some(frame)) => (owner,Update::Frame(frame)),
                    result => {
                        panel.stream = None;
                        (owner,Update::Error(result.err().map(|e|e.to_string()).unwrap_or_else(||"终端连接已结束".into())))
                    }
                }
            }
        };
        if updates.send(event).await.is_err() {
            break;
        }
    }
    panel.disconnect().await;
    services.close().await
}
