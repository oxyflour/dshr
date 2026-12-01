use std::io;
use std::path::PathBuf;
use std::thread;

use dshr_plugin_host::{Dependency, PluginHost, TitleProviderSettings, TitleSettings};
use serde_json::{Value, json};

use crate::{Cancellation, Session, title_text};

/// Configuration of title behavior for one resolved DSH profile.
pub struct SessionTitles {
    settings: TitleSettings,
    provider: Option<(PathBuf, TitleProviderSettings)>,
}

impl SessionTitles {
    pub fn new(
        settings: TitleSettings,
        provider: Option<(PathBuf, TitleProviderSettings)>,
    ) -> Self {
        Self { settings, provider }
    }

    pub(crate) fn prepare(&self, session: &Session) -> (Option<Value>, bool) {
        if session.has_title() {
            return (None, false);
        }
        let events = session.events();
        let mut messages = events.iter().filter_map(human_title_input);
        let Some((seq, text, cleaned)) = messages.next() else {
            return (None, false);
        };
        let (words, bytes) = self.settings.fallback_limits();
        let title = title_text::fallback(&cleaned, words, bytes);
        let fallback = (!title.is_empty()).then(|| {
            json!({"type": "session/title", "data": {
                "title": title, "messageSeqs": [seq], "source": {"kind": "fallback"}
            }})
        });
        let last_user = events.iter().rev().find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        });
        let generate = self.provider.as_ref().is_some_and(|(_, provider)| {
            let config = events
                .iter()
                .rev()
                .find(|event| event["type"] == "request/header")
                .map_or(&Value::Null, |event| &event["data"]["header"]["config"]);
            let route = provider.route(config);
            let bytes = crate::title_checkpoint::INPUT_PREFIX.len()
                + json!([{"seq": seq, "text": text}]).to_string().len();
            route["provider"] == "deepseek-official"
                && route["model"].is_string()
                && last_user.is_some_and(|event| event["seq"] == seq)
                && messages.next().is_none()
                && bytes <= provider.max_input_bytes()
                && session.header()["isSeeded"] != true
                && session.header()["origin"] != "subagent"
        });
        (fallback, generate)
    }

    /// Give the auxiliary title call the active write lease while the primary
    /// stream reads an immutable snapshot. The primary stream bounds its lifetime.
    pub(crate) fn concurrent<T>(
        &self,
        session: &mut Session,
        stream: impl FnOnce(&[Value], &std::path::Path, &str, &Value) -> T,
    ) -> T {
        let snapshot = session.events().to_vec();
        let workspace = session.workspace().to_owned();
        let id = session.id().to_owned();
        let header = session.shared_header();
        let stop = Cancellation::default();
        thread::scope(|scope| {
            let task = thread::Builder::new()
                .name("dshr-title".into())
                .spawn_scoped(scope, || {
                    if self.generate(session, &stop).is_err() && !stop.is_cancelled() {
                        eprintln!(
                            "dshr: session title generation failed; keeping the current title"
                        );
                    }
                });
            let result = stream(&snapshot, &workspace, &id, &header);
            stop.cancel();
            if let Ok(task) = task {
                let _ = task.join();
            }
            result
        })
    }

    fn generate(&self, session: &mut Session, stop: &Cancellation) -> io::Result<()> {
        stop.check()?;
        let (installation, settings) = self.provider.as_ref().expect("title provider is eligible");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let mut host = PluginHost::for_title_provider(installation, settings);
            let work = async {
                for dependency in Dependency::ALL {
                    host.set_dependency(dependency, true).await?;
                }
                host.mount_title_configured(self.settings).await?;
                host.connect().await?;
                let operation_start = session.events().len();
                let input = json!({"header": session.header(), "events": session.events()});
                host.refresh_title_with_provider(input, settings, |start, events| {
                    stop.check()?;
                    session.commit_title_provider_checkpoint(
                        start,
                        events,
                        operation_start,
                        self.settings.max_title_bytes(),
                        settings,
                    )
                })
                .await
                .map(|_| ())
            };
            let result = tokio::select! {
                result = work => result,
                _ = stop.cancelled() => return host.cancel_title_worker().await,
            };
            let shutdown = host.shutdown().await;
            result.and(shutdown)
        })
    }
}

fn human_title_input(event: &Value) -> Option<(u64, String, String)> {
    if event["type"] != "user/message" || event["data"]["source"]["kind"] != "user" {
        return None;
    }
    let text = event["data"]["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let cleaned = title_text::clean(&text);
    (!cleaned.is_empty()).then_some((event["seq"].as_u64()?, text, cleaned))
}
