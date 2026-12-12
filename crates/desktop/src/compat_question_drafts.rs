#[cfg(test)]
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
#[cfg(test)]
use sha2::{Digest, Sha256};
#[cfg(test)]
use tempfile::NamedTempFile;
#[cfg(test)]
use url::Origin;

#[cfg(test)]
const STORE: &str = "dsh.user-questions.drafts.v1";
#[cfg(test)]
const MAX_BYTES: usize = 1024 * 1024;
#[cfg(test)]
const INIT: &str = include_str!("../compat/question-drafts.js");

#[cfg(test)]
pub(super) struct CompatQuestionDrafts {
    id: String,
    path: PathBuf,
}

#[cfg(test)]
type Stored = BTreeMap<String, DraftState>;

#[cfg(test)]
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum DraftMessage {
    QuestionDraft {
        key: String,
        value: Option<DraftState>,
    },
}

#[cfg(test)]
#[derive(Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DraftState {
    progress_by_request: BTreeMap<String, Progress>,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    pub(super) index: usize,
    pub(super) drafts: Vec<Draft>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) wait: Option<Wait>,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    pub(super) selected: Vec<String>,
    pub(super) custom: String,
    pub(super) skipped: bool,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Wait {
    Editing,
    Waiting,
}

#[cfg(test)]
impl CompatQuestionDrafts {
    pub(super) fn new(home: &Path, session_id: &str) -> Self {
        let path = home
            .join("compat-question-drafts")
            .join(format!("{:x}.json", Sha256::digest(session_id.as_bytes())));
        Self {
            path,
            id: session_id.to_owned(),
        }
    }

    pub(super) fn initialization(&self, origin: &Origin) -> io::Result<String> {
        let options = json!({
            "sessionId": self.id,
            "origin": origin.ascii_serialization(),
            "entries": self.read()?,
        });
        Ok(format!("{INIT}({options});"))
    }

    fn owns_store(&self, key: &str) -> bool {
        key == STORE
            || key
                .strip_prefix(STORE)
                .and_then(|tail| tail.strip_prefix('.'))
                == Some(self.id.as_str())
    }

    fn sanitize(&self, state: &mut DraftState) {
        let owned = format!("question:{}:", self.id);
        state.progress_by_request.retain(|key, progress| {
            key.strip_prefix(&owned)
                .is_some_and(|tail| !tail.is_empty())
                && progress.index < progress.drafts.len()
        });
    }

    fn read(&self) -> io::Result<Stored> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Stored::new()),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        let mut stored: Stored = if bytes.len() <= MAX_BYTES {
            serde_json::from_slice(&bytes).unwrap_or_default()
        } else {
            Stored::new()
        };
        stored.retain(|key, draft| {
            self.sanitize(draft);
            self.owns_store(key) && !draft.progress_by_request.is_empty()
        });
        Ok(stored)
    }

    pub(super) fn receive(&self, body: &str) -> io::Result<()> {
        if body.len() > MAX_BYTES {
            return Ok(());
        }
        let Ok(DraftMessage::QuestionDraft { key, mut value }) = serde_json::from_str(body) else {
            return Ok(());
        };
        if !self.owns_store(&key) {
            return Ok(());
        }
        if let Some(draft) = &mut value {
            self.sanitize(draft);
        }
        let value = value.filter(|draft| !draft.progress_by_request.is_empty());
        if value.is_none() && !self.path.exists() {
            return Ok(());
        }
        let directory = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("missing draft directory"))?;
        fs::create_dir_all(directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut stored = self.read()?;
        if stored.get(&key) == value.as_ref() {
            return Ok(());
        }
        if let Some(value) = value {
            stored.insert(key, value);
        } else {
            stored.remove(&key);
        }
        let bytes = serde_json::to_vec(&stored)?;
        if bytes.len() > MAX_BYTES {
            return Ok(());
        }
        let mut staged = NamedTempFile::new_in(directory)?;
        staged.write_all(&bytes)?;
        staged.as_file().sync_all()?;
        staged.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn compatibility_drafts_survive_recreated_windows_and_stay_in_the_selected_session()
    -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let session = "selected";
        let key = format!("{STORE}.{session}");
        let draft = json!({
            "index": 1,
            "drafts": [
                {"selected": ["Option A"], "custom": "", "skipped": false},
                {"selected": [], "custom": "尚未发送  ", "skipped": true}
            ],
            "wait": "waiting"
        });
        let frame = |key: &str, value| {
            json!({"kind":"question-draft", "key":key, "value":value}).to_string()
        };
        let update = json!({"progressByRequest":{
            "question:selected:call:ptc:1":draft,
            "question:other:foreign":draft,
            "question:selected:bad-index":{"index":5,"drafts":[]},
        }});
        let window = CompatQuestionDrafts::new(home.path(), session);
        window.receive(&frame("another-plugin.store", update.clone()))?;
        assert!(!window.path.exists());
        window.receive(&frame(&key, update))?;
        let reopened = CompatQuestionDrafts::new(home.path(), session);
        let saved = serde_json::to_value(reopened.read()?)?;
        assert_eq!(
            saved,
            json!({(key.clone()):{"progressByRequest":{"question:selected:call:ptc:1":draft}}})
        );
        assert!(
            CompatQuestionDrafts::new(home.path(), "other")
                .read()?
                .is_empty()
        );
        let origin = url::Url::parse("http://127.0.0.1:47302")
            .map_err(io::Error::other)?
            .origin();
        let script = reopened.initialization(&origin)?;
        assert!(script.contains("http://127.0.0.1:47302") && script.contains("尚未发送  "));
        assert!(!script.contains("question:other:foreign"));
        reopened.receive(&frame(&key, Value::Null))?;
        assert!(
            CompatQuestionDrafts::new(home.path(), session)
                .read()?
                .is_empty()
        );
        Ok(())
    }
}
