use gpui::{AnyElement, App, Div, IntoElement, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, Button, IconName};
use serde_json::Value;
use url::Url;

use super::markdown_view::{Markdown, external_link};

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

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Fetch => "读取网页",
            Self::Search => "网页搜索",
        }
    }

    pub(super) fn icon(self) -> IconName {
        match self {
            Self::Fetch => IconName::FileText,
            Self::Search => IconName::Globe,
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
                markdown: Markdown::default(),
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

pub(super) struct WebSource {
    url: String,
    title: Option<String>,
    snippet: Option<String>,
    published_at: Option<String>,
}

impl WebSource {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            url: value["url"].as_str()?.into(),
            title: optional_string(value.get("title"))?.map(str::to_owned),
            snippet: optional_string(value.get("snippet"))?.map(str::to_owned),
            published_at: optional_string(value.get("publishedAt"))?.map(str::to_owned),
        })
    }

    fn render(&self, index: usize, cx: &App) -> impl IntoElement {
        let label = self
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(&self.url)
            .to_owned();
        div()
            .id(("web-source", index))
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(cx.theme().colors.border)
            .rounded_md()
            .child(link(label, external_link(&self.url)))
            .when_some(self.published_at.clone(), |item, date| {
                item.child(div().text_xs().child(date))
            })
            .when_some(self.snippet.clone(), |item, snippet| {
                item.child(div().child(snippet))
            })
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
        markdown: Markdown,
        truncated: bool,
    },
}

impl WebResult {
    pub(super) fn render(&self, cx: &App) -> Div {
        let card = div().flex().flex_col().gap_2().min_w_0().p_2();
        match self {
            Self::Fetch {
                url,
                status,
                truncated,
            } => card.child(link(url.clone(), external_link(url))).child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(format!("HTTP {status}"))
                    .when(*truncated, |row| row.child("网页内容已截断")),
            ),
            Self::Search {
                sources,
                answer,
                markdown,
                truncated,
            } => card
                .when_some(
                    answer.as_deref().filter(|text| !text.trim().is_empty()),
                    |card, answer| card.child(markdown.render(answer, 0, 13., cx)),
                )
                .when(sources.is_empty(), |card| card.child("没有搜索结果"))
                .children(
                    sources
                        .iter()
                        .enumerate()
                        .map(|(index, source)| source.render(index, cx)),
                )
                .when(*truncated, |card| {
                    card.child(div().text_xs().child("部分来源未显示"))
                }),
        }
    }
}

pub(super) fn link(label: String, url: Option<Url>) -> AnyElement {
    let text = div().min_w_0().truncate().child(label);
    match url {
        Some(url) => Button::new("web-link")
            .small()
            .ghost()
            .min_w_0()
            .max_w_full()
            .child(text.underline())
            .on_click(move |_, _, cx| cx.open_url(url.as_str()))
            .into_any_element(),
        None => text.into_any_element(),
    }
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
