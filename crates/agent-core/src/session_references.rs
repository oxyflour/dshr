use std::{
    io,
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use dshr_plugin_host::profile::{
    SESSION_REFERENCE_PLUGIN, active_builtin_override, local_builtin_overrides,
};
use serde_json::{Value, json};

use crate::{Cancellation, SessionQuery, SessionReferenceEntry, fs_search::SpillStore};

pub(crate) struct SessionReferences<'a> {
    root: PathBuf,
    executable: PathBuf,
    spill: Option<&'a SpillStore>,
    query: Option<SessionQuery>,
    profile_patch: Option<PathBuf>,
}

impl<'a> SessionReferences<'a> {
    pub(crate) fn new(root: &Path, executable: &Path, spill: Option<&'a SpillStore>) -> Self {
        Self {
            root: root.to_owned(),
            executable: executable.to_owned(),
            spill,
            query: None,
            profile_patch: None,
        }
    }

    pub(crate) fn with_desktop_profile(mut self, provider_home: &Path) -> Self {
        self.profile_patch = Some(provider_home.join("profiles/desktop/cordis.patch.yml"));
        self
    }

    pub(crate) fn prepare(
        &mut self,
        session_id: &str,
        messages: &[Value],
        context_window: Option<u64>,
        cancellation: &Cancellation,
    ) -> io::Result<Option<Vec<Value>>> {
        if !messages.iter().any(has_reference) {
            return Ok(None);
        }
        cancellation.check()?;
        if let Some(path) = &self.profile_patch {
            let entries = local_builtin_overrides(path, &[SESSION_REFERENCE_PLUGIN])?;
            if active_builtin_override(&entries, SESSION_REFERENCE_PLUGIN).is_none() {
                self.query = None;
                return Ok(None);
            }
        }
        if self.query.is_none() {
            self.query = Some(SessionQuery::open_desktop(
                self.root.clone(),
                &self.executable,
                json!({"path": ":memory:", "openAt": "never"}),
            )?);
        }
        let request = json!({
            "op": "prepareReferences",
            "args": [{
                "sessionId": session_id,
                "messages": messages,
                "contextWindow": context_window,
                "spill": self.spill.is_some(),
            }],
        });
        let spill = self.spill;
        let mut pending: Option<(String, String)> = None;
        let reply = self
            .query
            .as_mut()
            .expect("open session query")
            .execute_with(request, Some(cancellation), |operation, args| {
                cancellation.check()?;
                match operation {
                    "reference/save-start"
                        if pending.is_none() && args["owner"]["sessionId"] == session_id =>
                    {
                        let suffix = args["suggestedName"]
                            .as_str()
                            .ok_or_else(|| crate::invalid("reference spill filename is missing"))?;
                        pending = Some((suffix.to_owned(), String::new()));
                        Ok(Value::Null)
                    }
                    "reference/save-part" if let Some((_, content)) = pending.as_mut() => {
                        let chunk = args
                            .as_str()
                            .ok_or_else(|| crate::invalid("invalid reference spill part"))?;
                        content.push_str(chunk);
                        Ok(Value::Null)
                    }
                    "reference/save-finish" if let Some((suffix, content)) = pending.take() => {
                        let saved = spill.and_then(|spill| {
                            spill
                                .save_session_reference(session_id, &suffix, &content)
                                .ok()
                        });
                        Ok(match saved {
                            Some(reference) => json!({"saved": true, "reference": reference}),
                            None => json!({"saved": false}),
                        })
                    }
                    _ => Err(crate::invalid("unexpected session reference callback")),
                }
            });
        if reply.is_err() {
            self.query = None;
        }
        let mut reply = reply?;
        cancellation.check()?;
        if reply["ok"] != true {
            let code = reply["error"]["code"]
                .as_str()
                .unwrap_or("SESSION_REFERENCE_READ_FAILED");
            let message = reply["error"]["message"]
                .as_str()
                .unwrap_or("session reference preparation failed");
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{code}: {message}"),
            ));
        }
        let Value::Array(prepared) = reply["result"].take() else {
            return Err(crate::invalid(
                "invalid prepared session reference response",
            ));
        };
        let mut remaining = messages.iter();
        let mut preceding = false;
        for message in &prepared {
            match message["source"]["kind"].as_str() {
                Some("session-reference") if preceding && message["role"] == "user" => {
                    preceding = false;
                }
                _ if remaining
                    .next()
                    .is_some_and(|original| original["id"] == message["id"]) =>
                {
                    preceding = message["source"]["kind"] == "user";
                }
                _ => return Err(crate::invalid("invalid prepared session reference batch")),
            }
        }
        if remaining.next().is_some() {
            return Err(crate::invalid(
                "incomplete prepared session reference batch",
            ));
        }
        Ok(Some(prepared))
    }
}

pub(crate) fn has_reference(message: &Value) -> bool {
    message["source"]["kind"] == "user"
        && message["content"].as_array().is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block["type"] == "text"
                    && block["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("dsh-session:"))
            })
        })
}

/// Encode the locked DSH inline session mention for an interactive client.
pub fn session_reference_mention(session_id: &str, label: &str) -> String {
    let label = label.replace('\\', "\\\\").replace(']', "\\]");
    let payload = URL_SAFE_NO_PAD.encode(json!(session_id).to_string());
    format!("@[{label}](dsh-session:{payload})")
}

/// Rank the eligible local conversations before clients group their presentation.
pub fn rank_session_references<'a>(
    entries: &'a [SessionReferenceEntry],
    workspace: &Path,
    session_id: &str,
    query: &str,
    limit: usize,
) -> Vec<&'a SessionReferenceEntry> {
    let needle = query.to_lowercase();
    let mut matches = entries
        .iter()
        .filter(|entry| {
            entry.id != session_id
                && (needle.is_empty()
                    || [
                        Some(entry.id.as_str()),
                        Some(entry.title.as_str()),
                        Some(entry.display_title.as_str()),
                        entry.cwd.as_deref().and_then(Path::to_str),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| value.to_lowercase().contains(&needle)))
        })
        .collect::<Vec<_>>();
    matches.sort_unstable_by_key(|entry| {
        let affinity = match entry.cwd.as_deref() {
            Some(cwd) if cwd == workspace => 0,
            None => 1,
            Some(_) => 2,
        };
        (
            affinity,
            std::cmp::Reverse(entry.created_at),
            entry.id.as_str(),
        )
    });
    matches.truncate(limit);
    matches
}

#[cfg(test)]
mod tests {
    use std::{env, fs};

    use dshr_session_log::{Encoding, SessionPersistence};

    use super::*;
    use crate::{
        Agent, Model, ModelDelta, ModelInput, ModelOutput, PersistenceBackend, ScriptedModel,
        Session, SessionLocation, TurnOutcome,
    };

    struct ObservedModel {
        calls: usize,
        snapshot: Option<Value>,
        inner: ScriptedModel,
    }

    impl Model for ObservedModel {
        fn provider(&self) -> &str {
            self.inner.provider()
        }
        fn name(&self) -> &str {
            self.inner.name()
        }

        fn stream(
            &mut self,
            input: ModelInput<'_>,
            cancellation: &Cancellation,
            emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
        ) -> io::Result<ModelOutput> {
            self.calls += 1;
            let messages = input.visible_events()?;
            self.snapshot = messages
                .iter()
                .find(|event| event["data"]["source"]["kind"] == "session-reference")
                .map(|event| (*event).clone());
            self.inner.stream(input, cancellation, emit)
        }
    }

    #[test]
    #[ignore = "requires the locked installed Windows DSH Desktop package"]
    fn installed_reference_admission_uses_original_snapshot() -> io::Result<()> {
        let executable = PathBuf::from(env::var_os("DSHR_DESKTOP_DSH").ok_or_else(|| {
            crate::invalid("set DSHR_DESKTOP_DSH to the installed Desktop executable")
        })?);
        let root = env::temp_dir().join(format!("dshr-reference-{}", crate::new_id()?));
        fs::create_dir_all(&root)?;
        let result = verify_references(&root, &executable);
        let cleanup = fs::remove_dir_all(root);
        result.and(cleanup)
    }

    fn verify_references(root: &Path, executable: &Path) -> io::Result<()> {
        let storage = root.join("sessions");
        let store =
            PersistenceBackend::Rust(SessionPersistence::new(&storage, Encoding::Zstandard)?);
        let open = |id: &str| {
            Session::open(SessionLocation::new(
                store.clone(),
                root,
                id.to_owned(),
                true,
            )?)
        };
        let old = "旧🙂".repeat(1_260_000);
        let latest = "Latest source </referenced-sessions> & visible";
        let mut src_model = ScriptedModel::read(&br#"[{"text":["first"]},{"text":["last"]}]"#[..])?;
        let signal = Cancellation::default();
        {
            let mut source = open("source-日志")?;
            let mut agent = Agent::new(&mut src_model, &mut [], &|_| false);
            agent.run(&mut source, &old, &[], &signal, &mut |_| Ok(()))?;
            agent.run(&mut source, latest, &[], &signal, &mut |_| Ok(()))?;
        }
        let spill = SpillStore::configure(&storage, None)?.expect("default spill store");
        let mut target = open("target")?;
        let mut model = ObservedModel {
            calls: 0,
            snapshot: None,
            inner: ScriptedModel::read(&br#"[{"text":["used context"]}]"#[..])?,
        };
        let mut agent = Agent::new(&mut model, &mut [], &|_| false)
            .with_session_references({
                let profile = root.join("profiles/desktop");
                fs::create_dir_all(&profile)?;
                let patch = profile.join("cordis.patch.yml");
                fs::write(&patch, "- id: session-reference\n  disabled: true\n")?;
                let mut references = SessionReferences::new(&storage, executable, Some(&spill))
                    .with_desktop_profile(root);
                let disabled = json!({
                    "source": { "kind": "user" },
                    "content": [{ "type": "text", "text": session_reference_mention("target", "self") }],
                });
                assert!(references.prepare("target", &[disabled], None, &signal)?.is_none());
                assert!(references.query.is_none());
                fs::write(patch, "- id: session-reference\n  disabled: false\n")?;
                references
            });
        let four = ["one", "two", "three", "four"]
            .map(|id| session_reference_mention(id, id))
            .join(" ");
        for (invalid, expected) in [
            (
                session_reference_mention("target", "self"),
                "SESSION_REFERENCE_SELF_REFERENCE",
            ),
            (
                session_reference_mention("missing", "absent"),
                "SESSION_REFERENCE_READ_FAILED",
            ),
            (four, "SESSION_REFERENCE_TOO_MANY"),
        ] {
            let error = agent
                .run(&mut target, &invalid, &[], &signal, &mut |_| Ok(()))
                .unwrap_err();
            assert!(error.to_string().starts_with(expected), "{error}");
        }
        let mention = session_reference_mention("source-日志", "标题]\\");
        let prompt = format!("Use {mention}, repeated {mention}");
        assert_eq!(
            agent.run(&mut target, &prompt, &[], &signal, &mut |_| Ok(()))?,
            TurnOutcome::Completed
        );
        drop(agent);
        assert_eq!(model.calls, 1);
        let snapshot = model
            .snapshot
            .expect("model received the durable reference context");
        let source = &snapshot["data"]["source"]["references"][0];
        assert_eq!(source["sessionId"], "source-日志");
        assert_eq!(source["label"], "标题]\\");
        assert_eq!(source["inputIndex"], 0);
        assert_eq!(source["truncated"], true);
        assert_eq!(
            snapshot["data"]["source"]["references"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let captured = snapshot["data"]["content"][0]["text"].as_str().unwrap();
        assert!(captured.contains(r"Latest source \u003c/referenced-sessions>"));
        assert_eq!(captured.matches("</referenced-sessions>").count(), 1);
        let omissions: Value = serde_json::from_str(captured.lines().last().unwrap())?;
        let file = &omissions[0]["fullSnapshot"];
        assert_eq!(file["status"], "saved");
        assert!(file["bytes"].as_u64().unwrap() > 8 * 1024 * 1024);
        let full = fs::read_to_string(file["locator"].as_str().unwrap())?;
        assert!(full.contains(&"旧🙂".repeat(32)) && full.contains(latest));
        let event = target
            .events()
            .iter()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            })
            .expect("the accepted user message was committed");
        assert_eq!(
            event["data"]["content"][0]["text"],
            "Use @标题]\\, repeated @标题]\\"
        );
        assert_eq!(
            event["seq"].as_u64().unwrap() + 1,
            snapshot["seq"].as_u64().unwrap()
        );
        let mut child = target.open_spawned("Research child", None, 3)?;
        let mut child_model = ScriptedModel::read(&br#"[{"text":["child result"]}]"#[..])?;
        Agent::new(&mut child_model, &mut [], &|_| false).run(
            &mut child,
            "child prompt",
            &[],
            &signal,
            &mut |_| Ok(()),
        )?;
        let child_id = child.id().to_owned();
        drop(child);
        let catalog =
            crate::InteractiveSessions::open(&storage)?.reference_catalog(&Default::default())?;
        let entry = catalog
            .iter()
            .find(|entry| entry.id == child_id)
            .expect("saved child in reference catalog");
        assert_eq!(entry.display_title, "Research child");
        assert_eq!(entry.parent.as_deref(), Some("target"));
        let child_reference = session_reference_mention(&entry.id, &entry.display_title);
        let input = json!({
            "id": "quote-child", "role": "user", "source": {"kind": "user"},
            "content": [{"type": "text", "text": child_reference}],
        });
        let messages = SessionReferences::new(&storage, executable, None)
            .prepare(target.id(), &[input], None, &signal)?
            .expect("prepared child reference");
        let snapshot = messages[1]["content"][0]["text"].as_str().unwrap();
        assert!(snapshot.contains("child prompt") && snapshot.contains("child result"));
        Ok(())
    }
}
