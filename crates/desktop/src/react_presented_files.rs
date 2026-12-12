use std::{io, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{Image, ImageFormat};
use reqwest::{Method, header};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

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
        card: String,
        seq: u64,
        index: usize,
    },
    Launch {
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
            | Self::Applications { card, seq, index }
            | Self::Launch {
                card, seq, index, ..
            } => Some((card, *seq, Some(*index))),
        }
    }

    pub(super) fn is_review(&self) -> bool {
        matches!(self, Self::ChangesSummary { .. } | Self::ChangesDiff { .. })
    }

    pub(super) async fn execute(
        self,
        host: &Url,
        session: &str,
    ) -> io::Result<(u16, Option<Value>)> {
        let (path, limit) = match &self {
            Self::Host => ("/api/present.host", MAX_CATALOG),
            Self::ChangesSummary { .. } => ("/api/changes.summary", MAX_CHANGES_RESPONSE),
            Self::ChangesDiff { .. } => ("/api/changes.diff", MAX_CHANGES_RESPONSE),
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

#[cfg(test)]
pub(crate) fn assert_workspace_review_host(host: &Url, session: &str, seq: u64) -> io::Result<()> {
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
