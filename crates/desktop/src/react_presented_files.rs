use std::{io, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{Image, ImageFormat};
#[cfg(test)]
use reqwest::{Method, header};
use serde::Deserialize;
use serde_json::Value;
#[cfg(test)]
use url::Url;

#[cfg(test)]
use super::session_export::authenticated_host;

const MAX_CATALOG: usize = 192 * 1024;
const MAX_CHANGES_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub(super) enum PresentedRequest {
    Host,
    ChangesSummary {
        card: String,
        seq: u64,
    },
    ChangesDiff {
        card: String,
        seq: u64,
        index: usize,
    },
    Applications {
        review: Option<u64>,
        card: String,
        seq: u64,
        index: usize,
    },
    Launch {
        review: Option<u64>,
        card: String,
        seq: u64,
        index: usize,
        action: FileAction,
        application: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum FileAction {
    Open,
    Reveal,
}

impl PresentedRequest {
    pub(super) fn coordinates(&self) -> Option<(&str, u64, Option<usize>)> {
        match self {
            Self::Host => None,
            Self::ChangesSummary { card, seq } => Some((card, *seq, None)),
            Self::ChangesDiff { card, seq, index }
            | Self::Applications {
                card, seq, index, ..
            }
            | Self::Launch {
                card, seq, index, ..
            } => Some((card, *seq, Some(*index))),
        }
    }

    pub(super) fn review_ticket(&self) -> Option<u64> {
        match self {
            Self::Applications { review, .. } | Self::Launch { review, .. } => *review,
            _ => None,
        }
    }

    pub(super) fn is_review(&self) -> bool {
        self.review_ticket().is_some() || self.reads_archive()
    }

    fn reads_archive(&self) -> bool {
        matches!(self, Self::ChangesSummary { .. } | Self::ChangesDiff { .. })
    }

    pub(super) async fn local(
        self,
        home: &std::path::Path,
        scope: &super::TurnScope,
        cancel: &dshr_agent_core::Cancellation,
    ) -> io::Result<(u16, Option<Value>)> {
        use super::react_file_menu::workspace_read::{Access, authorize};
        use dshr_plugin_host::DesktopFileAction;
        use windows_sys::Win32::System::SystemInformation::{
            ComputerNameDnsHostname, GetComputerNameExW,
        };
        let access = if self.reads_archive() {
            Access::Changes
        } else {
            Access::Application
        };
        let _lease = authorize(home, access, cancel).await?;
        cancel.check()?;
        if matches!(self, Self::Host) {
            let mut name = [0u16; 256];
            let mut size = name.len() as u32;
            // SAFETY: the buffer and the in/out character count remain live for the call.
            if unsafe { GetComputerNameExW(ComputerNameDnsHostname, name.as_mut_ptr(), &mut size) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            let name = String::from_utf16_lossy(&name[..size as usize]);
            return Ok((
                200,
                Some(serde_json::json!({"name":name,"fileManager":"explorer","available":true})),
            ));
        }
        if self.reads_archive() {
            let (_, seq, index) = self.coordinates().ok_or(io::ErrorKind::InvalidInput)?;
            return match review(home, scope, seq, index) {
                Ok(value) => Ok((200, Some(value))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((404, None)),
                Err(error) => Err(error),
            };
        }
        let Some((_, seq, Some(index))) = self.coordinates() else {
            return Ok((400, None));
        };
        let _changes;
        let path = if self.review_ticket().is_some() {
            _changes = authorize(home, Access::Changes, cancel).await?;
            cancel.check()?;
            changed_path(home, scope, seq, index)?
        } else {
            let log = dshr_agent_core::InteractiveSessions::open(&home.join("sessions"))?
                .committed_log(&scope.0, &scope.1)?;
            log.events()
                .iter()
                .find(|e| e["seq"] == seq && e["type"] == "deliverables/presented")
                .and_then(|event| event["data"]["files"][index]["path"].as_str())
                .map(str::to_owned)
        };
        let Some(path) = path else {
            return Ok((404, None));
        };
        let list = matches!(self, Self::Applications { .. });
        let op = match self {
            Self::Applications { .. } => DesktopFileAction::Applications,
            Self::Launch {
                action: FileAction::Reveal,
                ..
            } => DesktopFileAction::Reveal,
            Self::Launch {
                action: FileAction::Open,
                application,
                ..
            } => DesktopFileAction::Open(application),
            _ => return Ok((400, None)),
        };
        match super::react_file_menu::workspace_read::application(
            op, home, &scope.0, &path, None, cancel,
        )
        .await
        {
            Ok(value) if list && serde_json::to_vec(&value)?.len() <= MAX_CATALOG => {
                Ok((200, Some(value)))
            }
            Ok(_) if !list => Ok((204, None)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((404, None)),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok((400, None)),
            _ => Ok((500, None)),
        }
    }

    #[cfg(test)]
    pub(super) async fn execute(
        self,
        host: &Url,
        session: &str,
    ) -> io::Result<(u16, Option<Value>)> {
        let (path, limit) = match &self {
            Self::Host => ("/api/present.host", MAX_CATALOG),
            Self::ChangesSummary { .. } => ("/api/changes.summary", MAX_CHANGES_RESPONSE),
            Self::ChangesDiff { .. } => ("/api/changes.diff", MAX_CHANGES_RESPONSE),
            Self::Applications { .. } | Self::Launch { .. } if self.review_ticket().is_some() => {
                ("/api/changes.open", MAX_CATALOG)
            }
            Self::Applications { .. } | Self::Launch { .. } => ("/api/present.open", MAX_CATALOG),
        };
        let mut url = host.join(path).map_err(io::Error::other)?;
        if let Some((_, seq, index)) = self.coordinates() {
            url.query_pairs_mut()
                .append_pair("sessionId", session)
                .append_pair("seq", &seq.to_string());
            if let Some(index) = index {
                url.query_pairs_mut()
                    .append_pair("index", &index.to_string());
            }
        }
        let method = if let Self::Launch {
            action,
            application,
            ..
        } = self
        {
            match action {
                FileAction::Reveal => {
                    url.query_pairs_mut().append_pair("action", "reveal");
                }
                FileAction::Open => {
                    if let Some(app) = application {
                        if app.is_empty() || app.len() > 512 || app.chars().any(char::is_control) {
                            return Ok((400, None));
                        }
                        url.query_pairs_mut().append_pair("application", &app);
                    }
                }
            }
            Method::POST
        } else {
            Method::GET
        };
        let (client, cookie) = authenticated_host(host).await?;
        let response = client
            .request(method.clone(), url)
            .header(header::ORIGIN, host.origin().ascii_serialization())
            .header(header::COOKIE, cookie)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(io::Error::other)?;
        let status = response.status();
        if !status.is_success() || method == Method::POST {
            return Ok((status.as_u16(), None));
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err(io::Error::other("原版文件接口响应过大"));
        }
        let bytes = response.bytes().await.map_err(io::Error::other)?;
        if bytes.len() > limit {
            return Err(io::Error::other("原版文件接口响应过大"));
        }
        let value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        Ok((status.as_u16(), Some(value)))
    }
}

pub(super) fn changed_path(
    home: &std::path::Path,
    scope: &super::TurnScope,
    seq: u64,
    index: usize,
) -> io::Result<Option<String>> {
    let summary = review(home, scope, seq, None)?;
    Ok(summary["files"][index]["path"].as_str().map(str::to_owned))
}

// An archive name is accepted only from a committed workspace/changes event.
// Resolve both files relative to one directory handle, including on reopen.
fn review(
    home: &std::path::Path,
    scope: &super::TurnScope,
    seq: u64,
    index: Option<usize>,
) -> io::Result<Value> {
    use dshr_agent_core::win_file::relative::Parent;
    use std::{io::Read, path::Path};
    let log = dshr_agent_core::InteractiveSessions::open(&home.join("sessions"))?
        .committed_log(&scope.0, &scope.1)?;
    let missing = io::ErrorKind::NotFound;
    let event = log
        .events()
        .iter()
        .find(|e| e["seq"] == seq && e["type"] == "workspace/changes")
        .ok_or(missing)?;
    let archive = event["data"]["dshrArchive"]
        .as_str()
        .filter(|s| s.len() == 36 && s.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()))
        .ok_or(missing)?;
    let root = home.canonicalize()?;
    let dir = Parent::open(&root, &Path::new("workspace-changes").join(archive), false)?;
    let read = |file: &str| -> io::Result<Value> {
        let input = dir.existing(file.as_ref(), true)?.ok_or(missing)?;
        let mut bytes = Vec::new();
        input
            .take((MAX_CHANGES_RESPONSE + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_CHANGES_RESPONSE {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    };
    let mut saved = read("summary.json")?;
    let mut summary = saved["summary"].take();
    if saved["session"] != scope.1
        || saved["workspace"].as_str().map(Path::new) != Some(scope.0.as_path())
        || summary["turn"].as_u64().is_none()
        || summary["turn"] != event["data"]["turn"]
    {
        return Err(missing.into());
    }
    let files = summary["files"].as_array().ok_or(missing)?;
    if let Some(index) = index {
        if index >= files.len() {
            return Err(missing.into());
        }
        return read(&format!("{index}.json"));
    }
    summary.as_object_mut().ok_or(missing)?.retain(|key, _| {
        matches!(
            key.as_str(),
            "turn" | "files" | "total" | "added" | "deleted"
        )
    });
    Ok(summary)
}

#[cfg(test)]
pub(crate) fn assert_presented_actions(
    host: &Url,
    home: &std::path::Path,
    scope: super::TurnScope,
    seq: u64,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for index in [None, Some(0), Some(1)] {
        let request = || match index {
            None => PresentedRequest::Host,
            Some(index) => PresentedRequest::Applications {
                review: None,
                card: String::new(),
                seq,
                index,
            },
        };
        let expected = runtime.block_on(request().execute(host, &scope.1))?;
        let actual = runtime.block_on(request().local(home, &scope, &Default::default()))?;
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn assert_workspace_review_host(
    host: &Url,
    home: &std::path::Path,
    workspace: &std::path::Path,
    session: &str,
    seq: u64,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (status, summary) = runtime.block_on(
        PresentedRequest::ChangesSummary {
            card: format!("workspace-review:{seq}"),
            seq,
        }
        .execute(host, session),
    )?;
    assert_eq!(status, 200);
    let scope = (workspace.to_owned(), session.to_owned());
    assert_eq!(summary.as_ref().unwrap(), &review(home, &scope, seq, None)?);
    assert!(review(home, &scope, seq, Some(usize::MAX)).is_err());
    assert!(
        review(
            home,
            &(workspace.to_owned(), "another-session".into()),
            seq,
            None
        )
        .is_err()
    );
    assert_eq!(summary.unwrap()["files"][1]["display"], "external.txt");
    let (status, diff) = runtime.block_on(
        PresentedRequest::ChangesDiff {
            card: format!("workspace-review:{seq}"),
            seq,
            index: 1,
        }
        .execute(host, session),
    )?;
    assert_eq!(status, 200);
    assert_eq!(diff.as_ref().unwrap(), &review(home, &scope, seq, Some(1))?);
    assert_eq!(diff.unwrap()["hunks"][0]["lines"][0], "+external source");
    let denied = runtime.block_on(
        PresentedRequest::ChangesDiff {
            card: format!("workspace-review:{seq}"),
            seq,
            index: 1,
        }
        .execute(host, "another-session"),
    )?;
    assert_eq!(denied, (404, None));
    Ok(())
}

pub(super) fn application_icon(source: &str) -> Option<Arc<Image>> {
    let (media, encoded) = source.split_once(',')?;
    let format = match media {
        "data:image/png;base64" => ImageFormat::Png,
        "data:image/svg+xml;base64" => ImageFormat::Svg,
        _ => return None,
    };
    if encoded.len() > MAX_CATALOG {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}
