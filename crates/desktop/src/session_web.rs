use serde_json::Value;
use url::Url;

use super::markdown_view::external_link;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WebTool {
    Fetch,
    Search,
}

impl WebTool {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "web_fetch" => Some(Self::Fetch),
            "web_search" => Some(Self::Search),
            _ => None,
        }
    }

    pub(super) fn summary(self, arguments: &str) -> Option<(String, Option<Url>)> {
        let args = serde_json::from_str::<Value>(arguments).ok()?;
        match self {
            Self::Fetch => {
                let url = non_empty(&args["url"])?;
                Some((url.to_owned(), external_link(url)))
            }
            Self::Search => {
                let queries = args["queries"]
                    .as_array()?
                    .iter()
                    .map(non_empty)
                    .collect::<Option<Vec<_>>>()?;
                (!queries.is_empty()).then(|| (queries.join(", "), None))
            }
        }
    }

    pub(super) fn result(self, arguments: &str, meta: &Value) -> Option<WebResult> {
        self.summary(arguments)?;
        let truncated = meta["truncated"].as_bool()?;
        match self {
            Self::Fetch => Some(WebResult::Fetch {
                url: meta["url"].as_str()?.into(),
                status: meta["statusCode"].as_i64()?,
                truncated,
            }),
            Self::Search => Some(WebResult::Search {
                sources: meta["sources"]
                    .as_array()?
                    .iter()
                    .map(WebSource::parse)
                    .collect::<Option<_>>()?,
                answer: optional_string(meta.get("answer"))?.map(str::to_owned),
                truncated,
            }),
        }
    }
}

fn non_empty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn optional_string(value: Option<&Value>) -> Option<Option<&str>> {
    match value {
        Some(value) => value.as_str().map(Some),
        None => Some(None),
    }
}

pub(super) struct WebSource;

impl WebSource {
    fn parse(value: &Value) -> Option<Self> {
        value["url"].as_str()?;
        optional_string(value.get("title"))?;
        optional_string(value.get("snippet"))?;
        optional_string(value.get("publishedAt"))?;
        Some(Self)
    }
}

pub(super) enum WebResult {
    Fetch {
        url: String,
        status: i64,
        truncated: bool,
    },
    Search {
        sources: Vec<WebSource>,
        answer: Option<String>,
        truncated: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn web_cards_keep_unsafe_destinations_as_text_and_reject_malformed_metadata() {
        for url in [
            "file:///C:/example.txt",
            "javascript:open()",
            "https://user:secret@example.test/",
        ] {
            let args = json!({"url":url}).to_string();
            assert_eq!(WebTool::Fetch.summary(&args), Some((url.to_owned(), None)));
        }
        assert_eq!(
            WebTool::Fetch
                .summary(r#"{"url":"https://example.test"}"#)
                .unwrap()
                .1
                .unwrap()
                .host_str(),
            Some("example.test")
        );
        let search = r#"{"queries":["中文资料","sources"]}"#;
        assert_eq!(
            WebTool::Search.summary(search),
            Some(("中文资料, sources".into(), None))
        );
        assert!(WebTool::Search.summary(r#"{"queries":[" "]}"#).is_none());
        assert!(WebTool::Search.result(search, &json!({"sources":[{"url":"https://example.test", "snippet":null}],"truncated":false})).is_none());
        assert!(
            WebTool::Fetch
                .result(
                    r#"{"url":"https://example.test"}"#,
                    &json!({"url":"https://example.test","statusCode":"200","truncated":false})
                )
                .is_none()
        );
    }
}
