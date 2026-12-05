use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use dshr_agent_core::{SPILL_READ_HINT, Session, win_file};
use dshr_plugin_host::profile::ProfilePlan;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    GetFileInformationByHandle,
};

use super::{SearchKind, invalid, paths};

pub(super) const RETRIEVAL_HINT: &str = "Use grep with this exact path to search within it.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpillRef {
    pub(super) locator: String,
    bytes: usize,
    retrieval_hint: &'static str,
}

pub(crate) struct SpillStore {
    root: PathBuf,
}

pub(super) struct SpillTarget {
    pub(super) path: PathBuf,
    _file: File,
    _directory: win_file::relative::Parent,
}

impl SpillStore {
    pub(crate) fn configure(
        data_root: &Path,
        profile: Option<&ProfilePlan>,
    ) -> io::Result<Option<Self>> {
        let mut root = data_root.join("search-results");
        if let Some(profile) = profile {
            let entry = profile
                .entries
                .iter()
                .rev()
                .find(|entry| entry["id"] == "spill-local");
            if entry.is_none_or(|entry| entry["disabled"] == true) {
                return Ok(None);
            }
            let config = profile.enabled_config("spill-local", "@deepseek-ai/dsh-spill-local")?;
            if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
                return Err(invalid("spill-local expects a literal config object"));
            }
            if let Some(value) = config.get("root") {
                root = value
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .ok_or_else(|| invalid("spill-local config.root expects a non-empty path"))?;
            }
        }
        Ok(Some(Self {
            root: std::path::absolute(root)?,
        }))
    }

    pub(super) fn save(
        &self,
        owner: &str,
        kind: SearchKind,
        content: &str,
    ) -> io::Result<SpillRef> {
        let locator = self.save_file(owner, &format!("{}-results.txt", kind.name()), content)?;
        Ok(SpillRef {
            locator,
            bytes: content.len(),
            retrieval_hint: RETRIEVAL_HINT,
        })
    }

    pub(crate) fn save_tool_result(
        &self,
        owner: &str,
        tool: &str,
        content: &str,
    ) -> io::Result<String> {
        self.save_file(owner, &tool_filename(tool), content)
    }

    pub(crate) fn save_session_reference(
        &self,
        owner: &str,
        filename: &str,
        content: &str,
    ) -> io::Result<SpillRef> {
        if !reference_filename(filename) {
            return Err(invalid("invalid session reference snapshot filename"));
        }
        Ok(SpillRef {
            locator: self.save_file(owner, filename, content)?,
            bytes: content.len(),
            retrieval_hint: SPILL_READ_HINT,
        })
    }

    fn save_file(&self, owner: &str, suffix: &str, content: &str) -> io::Result<String> {
        let directory = self.directory(owner, true)?;
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
        let nonce = u64::from_be_bytes(nonce) & 0xffff_ffff_ffff;
        let name = format!("{nonce:012x}-{suffix}");
        let file = directory.location()?.join(&name);
        let locator = paths::unprefixed(&file)?;
        let locator = locator
            .to_str()
            .ok_or_else(|| invalid("spill path must be Unicode"))?
            .to_owned();
        let mut stage = directory.stage()?;
        stage.file.write_all(content.as_bytes())?;
        stage.publish_synced(name.as_ref())?;
        Ok(locator)
    }

    pub(super) fn target(&self, session: &Session, requested: &Path) -> Option<SpillTarget> {
        if !requested.is_absolute() || !published_locator(session, requested) {
            return None;
        }
        let directory = self.directory(session.id(), false).ok()?;
        if requested.parent()? != paths::unprefixed(&directory.location().ok()?).ok()? {
            return None;
        }
        // Keep a no-delete/no-write lease through the path-based read or grep.
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(requested)
            .ok()?;
        let mut identity = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file remains open and identity is a writable Win32 information buffer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut identity) } == 0
            || identity.nNumberOfLinks != 1
            || identity.dwFileAttributes & paths::REPARSE_POINT != 0
            || !file.metadata().ok()?.is_file()
            || paths::unprefixed(&win_file::final_path(&file).ok()?).ok()? != requested
        {
            return None;
        }
        Some(SpillTarget {
            path: requested.to_owned(),
            _file: file,
            _directory: directory,
        })
    }

    fn directory(&self, owner: &str, create: bool) -> io::Result<win_file::relative::Parent> {
        if create {
            fs::create_dir_all(&self.root)?;
        }
        if !plain_metadata(&self.root)?.is_dir() {
            return Err(invalid("spill root is not a directory"));
        }
        let hash = format!("{:x}", Sha256::digest(owner.as_bytes()));
        let root = self.root.canonicalize()?;
        win_file::relative::Parent::open(
            &root,
            Path::new(&format!("session-{}", &hash[..12])),
            create,
        )
    }
}

fn published_locator(session: &Session, path: &Path) -> bool {
    let (Some(locator), Some(name)) = (
        path.to_str(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return false;
    };
    let Some((nonce, suffix)) = name.split_once('-') else {
        return false;
    };
    if nonce.len() != 12 || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    if reference_filename(suffix) {
        return session.events().iter().rev().any(|event| {
            event["type"] == "user/message" && published_reference(event, suffix, locator)
        });
    }
    let locator = format!("{locator}. ");
    let events = session.events();
    events.iter().rev().any(|event| {
        let message = &event["data"]["message"];
        if event["type"] != "tool/result" {
            return false;
        }
        let Some(footer) = message["content"][0]["text"].as_str().and_then(|text| {
            text.rsplit_once("\n\n(")
                .map(|(_, footer)| footer)
                .or_else(|| text.strip_prefix('('))
        }) else {
            return false;
        };
        event["sourceEventSeqs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|seq| events.get(usize::try_from(seq.as_u64()?).ok()?))
            .filter(|call| {
                call["type"] == "tool/call" && call["data"]["callId"] == message["toolCallId"]
            })
            .filter_map(|call| call["data"]["name"].as_str())
            .any(|tool| {
                let search_prefix = match (tool, suffix, message["isError"].as_bool()) {
                    ("glob", "glob-results.txt", Some(false)) => {
                        Some("Full sorted result stored at: ")
                    }
                    ("grep", "grep-results.txt", Some(false)) => {
                        Some("Full grep result stored at: ")
                    }
                    _ => None,
                };
                if let Some(prefix) = search_prefix {
                    return footer
                        .rsplit_once(prefix)
                        .and_then(|(_, rest)| rest.strip_prefix(&locator))
                        .and_then(|hint| hint.strip_suffix(')'))
                        .is_some_and(|hint| matches!(hint, RETRIEVAL_HINT | SPILL_READ_HINT));
                }
                tool != "read"
                    && suffix == tool_filename(tool)
                    && footer
                        .strip_prefix("Omitted ")
                        .and_then(|text| {
                            text.split_once(" bytes. Full formatted result stored at: ")
                        })
                        .is_some_and(|(count, rest)| {
                            count.parse::<u64>().is_ok()
                                && rest
                                    .strip_prefix(&locator)
                                    .and_then(|hint| hint.strip_suffix(')'))
                                    == Some(SPILL_READ_HINT)
                        })
            })
    })
}

fn reference_filename(name: &str) -> bool {
    matches!(
        name,
        "session-reference-1.txt" | "session-reference-2.txt" | "session-reference-3.txt"
    )
}

fn published_reference(event: &Value, filename: &str, locator: &str) -> bool {
    let source = &event["data"]["source"];
    if source["kind"] != "session-reference" || source["form"] != "recall" || source["version"] != 1
    {
        return false;
    }
    let Some(omissions) = event["data"]["content"][0]["text"]
        .as_str()
        .and_then(|text| text.split_once("\n</referenced-sessions>\n\n## Reference omissions\n\n"))
        .and_then(|(_, footer)| footer.split_once('\n'))
        .and_then(|(_, json)| serde_json::from_str::<Vec<Value>>(json).ok())
    else {
        return false;
    };
    let Some(references) = source["references"].as_array() else {
        return false;
    };
    references.iter().enumerate().any(|(index, reference)| {
        reference["truncated"] == true
            && filename == format!("session-reference-{}.txt", index + 1)
            && omissions.iter().any(|omission| {
                omission["sessionId"] == reference["sessionId"]
                    && omission["capturedThroughSeq"] == reference["capturedThroughSeq"]
                    && omission["omittedBytes"] == reference["omittedBytes"]
                    && omission["omittedMessages"] == reference["omittedMessages"]
                    && omission["fullSnapshot"]["status"] == "saved"
                    && omission["fullSnapshot"]["locator"] == locator
            })
    })
}

fn tool_filename(tool: &str) -> String {
    let mut name = String::new();
    for ch in tool.encode_utf16() {
        if ch < 128 && ((ch as u8).is_ascii_alphanumeric() || b"._-".contains(&(ch as u8))) {
            name.push(char::from(ch as u8));
        } else {
            let _ = write!(name, "~{ch:04X}");
        }
    }
    name.push_str(".txt");
    name
}

fn plain_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    if metadata.file_attributes() & paths::REPARSE_POINT != 0 {
        return Err(invalid("spill paths cannot be reparse points"));
    }
    Ok(metadata)
}
