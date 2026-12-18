use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use dshr_session_log::{Encoding, SessionLog, SessionPersistence, Tail, artifact_path};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    Cancellation,
    file_attachments::Reference,
    invalid,
    win_file::relative::{Parent, readonly},
};

pub struct OfficialSession {
    pub id: String,
    pub workspace: PathBuf,
    pub created_at: u64,
}

pub struct SessionImport {
    pub session: OfficialSession,
    pub copied: usize,
    pub existing: usize,
}

pub struct OfficialSessions {
    home: PathBuf,
    source: SessionPersistence,
    pub sessions: Vec<OfficialSession>,
}

impl OfficialSessions {
    /// Open the selected official DSH home for reading or its `sessions` directory.
    pub fn scan(folder: &Path, destination: &Path) -> io::Result<Self> {
        let folder = folder.canonicalize()?;
        let home = if folder
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("sessions"))
        {
            folder
                .parent()
                .ok_or_else(|| invalid("无法定位官方数据目录。"))?
                .to_owned()
        } else {
            folder
        };
        distinct_roots(&home, destination)?;
        let logs = Parent::open(&home, Path::new("sessions"), false)?.location()?;
        let source = SessionPersistence::new(&logs, Encoding::Zstandard)?;
        let headers: Vec<_> = source
            .list()?
            .into_iter()
            .map(|entry| entry.header)
            .collect();
        let mut sessions: Vec<_> = headers
            .iter()
            .filter(|header| header["origin"] != "subagent")
            .filter_map(official_session)
            .collect();
        sessions.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then(left.id.cmp(&right.id))
        });
        Ok(Self {
            home,
            source,
            sessions,
        })
    }

    /// Copy the selected history, its ancestors, and its subagent descendants.
    pub fn import(
        &self,
        destination: &Path,
        id: &str,
        cancel: &Cancellation,
    ) -> io::Result<SessionImport> {
        distinct_roots(&self.home, destination)?;
        let session = self
            .sessions
            .iter()
            .find(|session| session.id == id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到所选的官方会话。"))?;
        if !session.workspace.is_dir() {
            return Err(invalid(format!(
                "原工作区不存在：{}",
                session.workspace.display()
            )));
        }
        let headers: Vec<_> = self
            .source
            .list()?
            .into_iter()
            .map(|entry| entry.header)
            .collect();
        let mut logs = Vec::new();
        for id in Self::family(&headers, id)? {
            cancel.check()?;
            let log = self.source.read(id, None)?;
            if log.tail() != Tail::Complete {
                return Err(invalid(format!(
                    "会话 {id} 的末尾尚未完整写入，请关闭原版会话后重试。"
                )));
            }
            crate::SessionProjections::restore(log.events())
                .snapshot(log.header(), log.events())?;
            crate::session::visible_surface(log.events())?;
            crate::inbox::Inbox::restore(log.events())?;
            logs.push(log);
        }

        fs::create_dir_all(destination)?;
        let destination = destination.canonicalize()?;
        distinct_roots(&self.home, &destination)?;
        let session_directory = Parent::open(&destination, Path::new("sessions"), true)?;
        let session_root = session_directory.location()?;
        let store = SessionPersistence::new(&session_root, Encoding::Zstandard)?;
        for log in &logs {
            store.contains_copy(log)?;
        }
        copy_attachments(&self.home, &destination, &logs, cancel)?;
        cancel.check()?;

        let mut copied = 0;
        for log in &logs {
            // The commit phase runs to completion once all inputs have been validated.
            let publish = || {
                let artifact = artifact_path(Path::new(""), log.header(), Encoding::Zstandard)?;
                let _directory = Parent::open(
                    &session_root,
                    artifact.parent().expect("log directory"),
                    true,
                )?;
                store.import_copy(log)
            };
            match publish() {
                Ok(true) => copied += 1,
                Ok(false) => (),
                Err(error) if copied > 0 => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("已导入 {copied} 个会话，可重试其余会话。{error}"),
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(SessionImport {
            session: OfficialSession {
                id: session.id.clone(),
                workspace: session.workspace.clone(),
                created_at: session.created_at,
            },
            copied,
            existing: logs.len() - copied,
        })
    }

    fn family<'a>(headers: &'a [Value], selected: &'a str) -> io::Result<Vec<&'a str>> {
        let headers: HashMap<_, _> = headers
            .iter()
            .filter_map(|header| Some((header["id"].as_str()?, header)))
            .collect();
        let mut ascending = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(selected);
        while let Some(id) = current {
            if !seen.insert(id) {
                return Err(invalid("官方会话的父会话关系形成了循环。"));
            }
            let header = headers
                .get(id)
                .ok_or_else(|| invalid(format!("缺少关联会话 {id}。")))?;
            ascending.push(id);
            current = header["parentSession"].as_str();
        }
        ascending.reverse();
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, header) in &headers {
            if header["origin"] == "subagent"
                && let Some(parent) = header["parentSession"].as_str()
            {
                children.entry(parent).or_default().push(id);
            }
        }
        for ids in children.values_mut() {
            ids.sort_unstable();
        }
        let mut index = ascending.len() - 1;
        while index < ascending.len() {
            if let Some(ids) = children.get(ascending[index]) {
                ascending.extend(ids.iter().copied().filter(|id| seen.insert(id)));
            }
            index += 1;
        }
        Ok(ascending)
    }
}

fn official_session(header: &Value) -> Option<OfficialSession> {
    let workspace = PathBuf::from(header["cwd"].as_str()?);
    workspace.is_absolute().then_some(OfficialSession {
        id: header["id"].as_str()?.to_owned(),
        workspace,
        created_at: header["createdAt"].as_u64()?,
    })
}

fn distinct_roots(source: &Path, destination: &Path) -> io::Result<()> {
    let destination = physical_destination(&std::path::absolute(destination)?)?;
    if destination.starts_with(source) || source.starts_with(&destination) {
        return Err(invalid("官方数据和 DSHR 数据必须位于独立目录。"));
    }
    Ok(())
}

fn physical_destination(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let name = path.file_name().ok_or(error)?;
            Ok(physical_destination(path.parent().expect("absolute path with a name"))?.join(name))
        }
        Err(error) => Err(error),
    }
}

struct Object<'a> {
    digest: &'a str,
    bytes: u64,
}

fn attachment<'a>(
    part: &'a Value,
    objects: &mut HashMap<PathBuf, (PathBuf, Object<'a>)>,
) -> io::Result<()> {
    let Some(reference) = part.get("attachment") else {
        return Ok(());
    };
    match part["type"].as_str() {
        Some("image") => {
            let digest = reference["attachmentId"]
                .as_str()
                .and_then(|id| id.strip_prefix("sha256:"))
                .filter(|id| {
                    id.len() == 64
                        && id
                            .bytes()
                            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                })
                .ok_or_else(|| invalid("图片附件摘要无效。"))?;
            let bytes = reference["bytes"]
                .as_u64()
                .filter(|bytes| *bytes > 0)
                .ok_or_else(|| invalid("图片附件大小无效。"))?;
            let path = object_path("objects", digest);
            register(objects, path.clone(), path, digest, bytes)?;
        }
        Some("file") => {
            let file =
                Reference::from_wire(reference).ok_or_else(|| invalid("普通文件附件引用无效。"))?;
            let canonical = object_path("file-objects", file.digest);
            register(
                objects,
                canonical.clone(),
                canonical.clone(),
                file.digest,
                file.bytes,
            )?;
            let alias = file.directory().join(file.name());
            register(objects, alias, canonical, file.digest, file.bytes)?;
        }
        _ => (),
    }
    Ok(())
}

fn register<'a>(
    objects: &mut HashMap<PathBuf, (PathBuf, Object<'a>)>,
    destination: PathBuf,
    source: PathBuf,
    digest: &'a str,
    bytes: u64,
) -> io::Result<()> {
    if let Some((_, previous)) = objects.get(&destination) {
        if previous.bytes != bytes || previous.digest != digest {
            return Err(invalid("同一附件存在冲突的大小或摘要。"));
        }
    } else {
        objects.insert(destination, (source, Object { digest, bytes }));
    }
    Ok(())
}

fn object_path(group: &str, digest: &str) -> PathBuf {
    Path::new("attachments\\v1")
        .join(group)
        .join(&digest[..2])
        .join(digest)
}

impl crate::SubmittedContent {
    /// Check a staged draft against the same local content store used by imports.
    /// Never resolve a path supplied by the draft or reopen the original source.
    pub fn verify_staged_attachment(&self, home: &Path, cancel: &Cancellation) -> io::Result<()> {
        let part = serde_json::to_value(self)?;
        let mut objects = HashMap::new();
        attachment(&part, &mut objects)?;
        if objects.is_empty() {
            return Err(invalid("草稿附件引用无效。"));
        }
        let home = home.canonicalize()?;
        for (path, (_, info)) in objects {
            cancel.check()?;
            let parent = Parent::open(&home, path.parent().unwrap(), false)?;
            let mut file = parent
                .existing(path.file_name().unwrap(), true)?
                .ok_or_else(|| invalid("草稿附件缺失。"))?;
            check_object(&mut file, &mut io::sink(), &info, cancel)?;
        }
        Ok(())
    }
}

fn copy_attachments(
    source: &Path,
    destination: &Path,
    logs: &[std::sync::Arc<SessionLog>],
    cancel: &Cancellation,
) -> io::Result<()> {
    let mut objects = HashMap::new();
    for log in logs {
        let mut pending: Vec<_> = log.events().iter().collect();
        while let Some(value) = pending.pop() {
            match value {
                Value::Array(items) => pending.extend(items),
                Value::Object(fields) => {
                    attachment(value, &mut objects)?;
                    pending.extend(fields.values());
                }
                _ => (),
            }
        }
    }
    for (target, (original, info)) in objects {
        cancel.check()?;
        let source_name = original.file_name().expect("object name");
        let source = Parent::open(source, original.parent().expect("object directory"), false)?;
        let mut input = source.existing(source_name, true)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("缺少附件 {}。", info.digest),
            )
        })?;
        let parent = Parent::open(
            destination,
            target.parent().expect("object directory"),
            true,
        )?;
        let name = target.file_name().expect("object name");
        if let Some(mut existing) = parent.existing_attachment(name)? {
            check_object(&mut input, &mut io::sink(), &info, cancel)?;
            check_object(&mut existing, &mut io::sink(), &info, cancel)?;
            readonly(&existing)?;
        } else {
            publish_object(&parent, name, &mut input, &info, cancel)?;
        }
    }
    Ok(())
}

fn publish_object(
    parent: &Parent,
    name: &OsStr,
    input: &mut fs::File,
    info: &Object<'_>,
    cancel: &Cancellation,
) -> io::Result<()> {
    let mut stage = parent.stage_attachment()?;
    check_object(input, &mut stage.file, info, cancel)?;
    stage.file.sync_all()?;
    match stage.publish_attachment(name) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let mut existing = parent.existing_attachment(name)?.ok_or(error)?;
            check_object(&mut existing, &mut io::sink(), info, cancel)?;
            readonly(&existing)
        }
        Err(error) => Err(error),
    }
}

fn check_object(
    input: &mut fs::File,
    output: &mut impl Write,
    info: &Object<'_>,
    cancel: &Cancellation,
) -> io::Result<()> {
    let metadata = input.metadata()?;
    if !metadata.is_file() || metadata.len() != info.bytes {
        return Err(invalid(format!("附件 {} 的大小不匹配。", info.digest)));
    }
    let mut digest = Sha256::new();
    let mut remaining = info.bytes;
    let mut buffer = [0u8; 64 * 1024];
    while remaining > 0 {
        cancel.check()?;
        let count = remaining.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..count])?;
        digest.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }
    if format!("{:x}", digest.finalize()) != info.digest {
        return Err(invalid(format!("附件 {} 的摘要不匹配。", info.digest)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dshr_session_log::V4SessionWriter;
    use serde_json::json;

    fn header(id: &str, workspace: &Path) -> Value {
        json!({"type":"session","version":4,"id":id,"cwd":workspace,"createdAt":1,"isSeeded":false,"delegationDepth":0})
    }

    fn object(home: &Path, namespace: &str, data: &[u8]) -> io::Result<(String, PathBuf)> {
        let digest = format!("{:x}", Sha256::digest(data));
        let path = object_path(namespace, &digest);
        fs::create_dir_all(home.join(path.parent().unwrap()))?;
        fs::write(home.join(&path), data)?;
        Ok((digest, path))
    }

    #[test]
    fn imports_session_and_subagent_images_and_files_without_touching_source() -> io::Result<()> {
        let temp = crate::new_id()?;
        let root = std::env::temp_dir().join(temp);
        let source = root.join("official");
        let target = root.join("dshr");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace)?;
        let notes = b"Notes from the original workspace.\n";
        let image = b"Stored image payload";
        let (file_digest, file) = object(&source, "file-objects", notes)?;
        let (image_digest, image_path) = object(&source, "objects", image)?;
        let content = json!([
            {"type":"file","attachment":{"attachmentId":format!("sha256:{file_digest}"),"name":"工作说明.txt","bytes":notes.len()}},
            {"type":"image","attachment":{"attachmentId":format!("sha256:{image_digest}"),"mediaType":"image/png","name":"fixture.png","width":1,"height":1,"bytes":image.len()}}
        ]);
        let logs = source.join("sessions");
        let root_header = header("parent", &workspace);
        let mut child = header("child", &workspace);
        child["origin"] = json!("subagent");
        child["parentSession"] = json!("parent");
        child["delegationDepth"] = json!(1);
        let event = json!({"seq":0,"time":1,"type":"user/message","surfaceOp":"append","data":{"id":"input", "role":"user","source":{"kind":"user"},"content":content}});
        drop(V4SessionWriter::create(
            &logs,
            Encoding::Jsonl,
            &root_header,
            std::slice::from_ref(&event),
        )?);
        drop(V4SessionWriter::create(
            &logs,
            Encoding::Jsonl,
            &child,
            &[],
        )?);
        let source_log = artifact_path(&logs, &root_header, Encoding::Jsonl)?;
        let original = fs::read(&source_log)?;
        let import = OfficialSessions::scan(&logs, &target)?;
        assert_eq!(import.sessions.len(), 1);
        let cancel = Cancellation::default();
        let result = import.import(&target, "parent", &cancel)?;
        assert_eq!((result.copied, result.existing), (2, 0));
        let copied = SessionPersistence::new(&target.join("sessions"), Encoding::Zstandard)?;
        assert_eq!(copied.read("parent", None)?.events(), &[event]);
        assert_eq!(copied.read("child", None)?.header(), &child);
        assert_eq!(fs::read(target.join(file))?, notes);
        assert_eq!(fs::read(target.join(image_path))?, image);
        let alias = Reference::from_wire(&content[0]["attachment"])
            .unwrap()
            .path(&target);
        assert_eq!(fs::read(alias)?, notes);
        assert_eq!(fs::read(source_log)?, original);
        assert!(!source.join("attachments/v1/files").exists());
        let again = import.import(&target, "parent", &cancel)?;
        assert_eq!((again.copied, again.existing), (0, 2));
        let continued = json!({"seq":1,"time":2,"type":"turn/start","data":{"turn":1}});
        let copied_path =
            artifact_path(&target.join("sessions"), &root_header, Encoding::Zstandard)?;
        V4SessionWriter::open(&copied_path)?.append(std::slice::from_ref(&continued))?;
        let conflict = import
            .import(&target, "parent", &cancel)
            .err()
            .expect("different history");
        assert_eq!(conflict.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            copied.read("parent", None)?.events().last(),
            Some(&continued)
        );
        let blocked = root.join("damaged-import");
        fs::write(
            source.join(object_path("objects", &image_digest)),
            vec![b'!'; image.len()],
        )?;
        let failure = import
            .import(&blocked, "parent", &cancel)
            .err()
            .expect("bad attachment digest");
        assert!(failure.to_string().contains("摘要不匹配"));
        assert!(
            SessionPersistence::new(&blocked.join("sessions"), Encoding::Zstandard)?
                .list()?
                .is_empty()
        );
        let nested = source.join("bad-destination");
        assert!(OfficialSessions::scan(&source, &nested).is_err());
        assert!(!nested.exists());
        Ok(())
    }
}
