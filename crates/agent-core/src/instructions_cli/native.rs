use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA1_ALG_HANDLE, BCryptHash};

use super::{GLOBAL_NAME, ID, InstructionAccess, safe_name};
use crate::fs_search::{encode_hex, open_scoped_text};
use crate::workspace_context::resolve_home;

// These literals are the model-facing contract of dsh-agent-instructions 0.2.2-rc.5.
const INTRO: &str = "The following workspace instructions may be relevant to your work. Use them as guidance when applicable. More specific instructions take precedence over broader ones. They do not override system, developer, or direct user instructions.";
const REPLACEMENT: &str = "This complete workspace instruction baseline replaces all earlier workspace instruction baselines.";
const GUIDANCE: &str = "Use them as guidance when relevant; more specific instructions take precedence. They do not override system, developer, or direct user instructions.";
const GLOBAL_SCOPES: [&str; 2] = ["user-global", "agents-global"];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Identity<'a> {
    project_root: String,
    project_root_markers: &'a [String],
    max_bytes: u64,
    max_source_bytes: u64,
    instruction_file_candidates: &'a [String],
    local_instruction_file_candidates: &'a [String],
}

#[derive(Clone, Serialize, Deserialize)]
struct Change {
    action: Action,
    scope: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Set,
    Replace,
    Remove,
}

struct Candidate {
    dir: String,
    scope: String,
    display: String,
    path: PathBuf,
    global: Option<usize>,
}

struct Loaded<'a> {
    file: &'a Candidate,
    content: String,
    digest: String,
}

impl Loaded<'_> {
    fn change(&self, action: Action) -> Change {
        Change {
            action,
            scope: self.file.scope.clone(),
            path: self.file.display.clone(),
            digest: Some(self.digest.clone()),
        }
    }
}

pub(super) fn compose(
    access: &InstructionAccess<'_>,
    cwd: &Path,
    visible: &[&Value],
    touches: &[String],
) -> io::Result<Option<Value>> {
    let settings = access.settings;
    let max_bytes = settings.config["maxBytes"]
        .as_u64()
        .filter(|bytes| *bytes < 1 << 53)
        .ok_or_else(|| unsupported("fractional or extended instruction budget"))?;
    // Original tool callbacks stage projections in the order that calls completed.
    if touches.len() > 1 {
        return Err(unsupported("multiple file results in one step"));
    }
    for (name, actual) in [
        ("instructionFileCandidates", &settings.base_candidates),
        ("localInstructionFileCandidates", &settings.local_candidates),
    ] {
        if settings.config[name]
            .as_array()
            .is_some_and(|input| input.len() != actual.len())
        {
            return Err(unsupported("unsupported instruction candidate name"));
        }
    }
    let relative_cwd = cwd.strip_prefix(&access.root).map_err(io::Error::other)?;
    let identity = serde_json::to_string(&Identity {
        project_root: relative_cwd
            .components()
            .map(|_| "..")
            .collect::<Vec<_>>()
            .join("\\"),
        project_root_markers: &settings.markers,
        max_bytes,
        max_source_bytes: settings.max_source_bytes,
        instruction_file_candidates: &settings.base_candidates,
        local_instruction_file_candidates: &settings.local_candidates,
    })?;

    let mut effective = HashMap::<String, Change>::new();
    let mut known_directories = Vec::new();
    let mut seen = HashSet::new();
    let mut prior_baseline = None;
    for message in visible {
        let source = &message["source"];
        let changes: Vec<Change> = serde_json::from_value(source["changes"].clone())
            .map_err(|_| unsupported("unsupported instruction history"))?;
        for change in &changes {
            let (directory, name) = change
                .scope
                .split_once('\0')
                .filter(|(_, name)| safe_name(name))
                .ok_or_else(|| unsupported("unsupported instruction scope"))?;
            if !settings.candidates().any(|candidate| candidate == name)
                && !(GLOBAL_SCOPES.contains(&directory) && name == GLOBAL_NAME)
            {
                return Err(unsupported("historic instruction uses other candidates"));
            }
            if seen.insert(directory.to_owned()) {
                known_directories.push(directory.to_owned());
            }
            effective.insert(change.scope.clone(), change.clone());
        }
        if source["baseline"] == true {
            prior_baseline = Some((source["baselineIdentity"].as_str(), changes));
        }
    }
    let keep_baseline = prior_baseline
        .as_ref()
        .is_some_and(|(prior, _)| *prior == Some(&identity));
    let mut baseline_dirs = GLOBAL_SCOPES.map(str::to_owned).to_vec();
    let mut chain = cwd
        .ancestors()
        .take_while(|path| path.starts_with(&access.root))
        .collect::<Vec<_>>();
    chain.reverse();
    for path in chain {
        baseline_dirs.push(project_directory(&access.root, path)?);
    }
    let globals = settings.global_roots();
    let displays = [
        home_display(globals[0], ".dsh", "$DSH_HOME")?,
        home_display(globals[1], ".agents", "$DSH_AGENTS_HOME")?,
    ];
    let dirs = baseline_dirs
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let mut contexts = Vec::new();
    let mut changes = Vec::new();
    if !keep_baseline {
        let candidates = candidates(access, &baseline_dirs, &displays)?;
        let files = load(access, &candidates, max_bytes)?;
        if !files.is_empty() || prior_baseline.is_some() {
            let intro = match (&prior_baseline, files.is_empty()) {
                (None, _) => INTRO.to_owned(),
                (Some(_), false) => format!("{REPLACEMENT} {INTRO}"),
                (Some(_), true) => {
                    format!("{REPLACEMENT} No workspace instructions are currently active.")
                }
            };
            let sections = files.iter().map(baseline_section);
            contexts.push(frame(Some(intro), sections, max_bytes)?);
            let new_scopes: HashSet<_> =
                files.iter().map(|item| item.file.scope.as_str()).collect();
            if let Some((_, prior)) = prior_baseline {
                for change in prior {
                    if change.action != Action::Remove
                        && !new_scopes.contains(change.scope.as_str())
                    {
                        changes.push(removal(&change));
                    }
                }
            }
            changes.extend(files.iter().map(|file| file.change(Action::Set)));
            for change in &changes {
                effective.insert(change.scope.clone(), change.clone());
            }
        }
    }
    let has_baseline = !contexts.is_empty();

    let mut update_dirs = if keep_baseline {
        baseline_dirs.clone()
    } else {
        Vec::new()
    };
    for directory in known_directories {
        if !dirs.contains(directory.as_str()) {
            update_dirs.push(directory);
        }
    }
    if let Some(touched) = touches.first() {
        let path = Path::new(touched);
        if !path.is_absolute() {
            return Err(unsupported("relative instruction tool result path"));
        }
        if let Some(parent) = path
            .parent()
            .filter(|dir| *dir != cwd && dir.starts_with(cwd))
        {
            let relative = parent.strip_prefix(cwd).map_err(io::Error::other)?;
            if !relative.to_string_lossy().starts_with("..") {
                let mut nested = parent
                    .ancestors()
                    .take_while(|dir| *dir != cwd)
                    .collect::<Vec<_>>();
                nested.reverse();
                for directory in nested {
                    update_dirs.push(project_directory(&access.root, directory)?);
                }
            }
        }
    }
    let candidates = candidates(access, &update_dirs, &displays)?;
    let files = load(access, &candidates, max_bytes)?;
    if keep_baseline {
        // Resume must honor files that the original budgeted baseline omitted.
        frame(
            Some(INTRO.to_owned()),
            files
                .iter()
                .filter(|item| dirs.contains(item.file.dir.as_str()))
                .map(baseline_section),
            max_bytes,
        )?;
    }
    let loaded: HashMap<_, _> = files
        .iter()
        .map(|file| (file.file.scope.as_str(), file))
        .collect();
    let mut sections = Vec::new();
    for candidate in &candidates {
        let previous = effective
            .get(&candidate.scope)
            .filter(|change| change.action != Action::Remove);
        match (previous, loaded.get(candidate.scope.as_str())) {
            (Some(old), Some(file))
                if old.path == file.file.display && old.digest.as_ref() == Some(&file.digest) => {}
            (Some(_), Some(file)) => {
                sections.push(format!("Updated instructions from: {}\n\nThis file changed after it was loaded. Use the following content instead of the previously loaded instructions from this file.\n\n{}", file.file.display, file.content));
                changes.push(file.change(Action::Replace));
            }
            (None, Some(file)) => {
                let applicability = if file.file.global.is_some() {
                    "These user-global instructions apply to all work.".to_owned()
                } else {
                    format!(
                        "These instructions apply to work under `{}`.",
                        file.file.dir
                    )
                };
                sections.push(format!(
                    "Additional instructions from: {}\n\n{applicability} {GUIDANCE}\n\n{}",
                    file.file.display, file.content
                ));
                changes.push(file.change(Action::Set));
            }
            (Some(old), None) => {
                sections.push(format!("Instructions removed: {}\n\nThe previously loaded instructions from this file no longer apply.", old.path));
                changes.push(removal(old));
            }
            (None, None) => {}
        }
    }
    if !sections.is_empty() {
        contexts.push(frame(None, sections, max_bytes)?);
    }
    access.cancel.check()?;
    if contexts.is_empty() {
        return Ok(None);
    }
    let content: Vec<_> = contexts
        .into_iter()
        .map(|text| json!({"type": "text", "text": text}))
        .collect();
    let mut source = json!({"kind": ID, "form": "instructions", "changes": changes});
    if has_baseline {
        source["baseline"] = json!(true);
        source["baselineIdentity"] = json!(identity);
    }
    Ok(Some(
        json!({"id": dshr_agent_core::new_id()?, "role": "user", "content": content, "source": source}),
    ))
}

fn project_directory(root: &Path, directory: &Path) -> io::Result<String> {
    let relative = directory.strip_prefix(root).map_err(io::Error::other)?;
    if relative.as_os_str().is_empty() {
        return Ok(".".to_owned());
    }
    let relative = relative
        .to_str()
        .ok_or_else(|| unsupported("non-Unicode instruction path"))?;
    let path = Path::new(relative);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || path.components().next().is_some_and(|first| {
            GLOBAL_SCOPES
                .iter()
                .any(|scope| first.as_os_str() == *scope)
        })
    {
        return Err(unsupported("reserved instruction directory"));
    }
    Ok(relative.to_owned())
}

fn home_display(path: &Path, default: &str, variable: &'static str) -> io::Result<String> {
    let default_home = resolve_home(None, default)?;
    Ok(if path == default_home {
        format!("~/{default}")
    } else {
        variable.to_owned()
    })
}

fn candidates(
    access: &InstructionAccess<'_>,
    directories: &[String],
    displays: &[String; 2],
) -> io::Result<Vec<Candidate>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut seen_displays = HashSet::new();
    for directory in directories {
        if !seen.insert(directory) {
            continue;
        }
        if let Some(index) = GLOBAL_SCOPES.iter().position(|scope| *scope == directory) {
            out.push(Candidate {
                dir: directory.clone(),
                scope: format!("{directory}\0{GLOBAL_NAME}"),
                display: format!("{}/{GLOBAL_NAME}", displays[index]),
                path: access.settings.global_roots()[index].join(GLOBAL_NAME),
                global: Some(index),
            });
            continue;
        }
        let absolute = access.root.join(directory);
        if project_directory(&access.root, &absolute)? != *directory && directory != "." {
            return Err(unsupported("unresolved historic instruction directory"));
        }
        for name in access.settings.candidates() {
            let display = if directory == "." {
                name.clone()
            } else {
                format!("{directory}\\{name}")
            };
            if !seen_displays.insert(display.clone()) {
                continue;
            }
            out.push(Candidate {
                dir: directory.clone(),
                scope: format!("{directory}\0{name}"),
                display,
                path: absolute.join(name),
                global: None,
            });
        }
    }
    Ok(out)
}

fn load<'a>(
    access: &InstructionAccess<'_>,
    candidates: &'a [Candidate],
    max_bytes: u64,
) -> io::Result<Vec<Loaded<'a>>> {
    let mut contents = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut seen_contents = HashMap::<&str, HashSet<String>>::new();
    for file in candidates {
        access.cancel.check()?;
        let boundary = file.global.map_or(access.root.as_path(), |index| {
            access.settings.global_roots()[index]
        });
        if file.global.is_some() {
            match std::fs::metadata(boundary) {
                Ok(info) if info.is_dir() => {}
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(unsupported("unavailable instruction home")),
            }
        }
        let Some((_, mut handle)) = open_scoped_text(boundary, &file.path)
            .map_err(|_| unsupported("instruction file needs original filesystem handling"))?
        else {
            continue;
        };
        if !seen_paths.insert(&file.path) {
            return Err(unsupported(
                "multiple logical scopes share an instruction path",
            ));
        }
        if handle.limit() > access.settings.max_source_bytes {
            return Err(unsupported("instruction source exceeds the byte limit"));
        }
        if handle.limit() > max_bytes {
            return Err(unsupported(
                "workspace instructions need original byte-budget rendering",
            ));
        }
        let mut bytes = Vec::new();
        let mut chunk = [0; 32 * 1024];
        loop {
            access.cancel.check()?;
            let read = handle
                .read(&mut chunk)
                .map_err(|_| unsupported("unavailable instruction source"))?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        let content =
            String::from_utf8(bytes).map_err(|_| unsupported("non-UTF-8 instruction source"))?;
        let group = if file.global.is_some() {
            GLOBAL_SCOPES[0]
        } else {
            &file.dir
        };
        if !seen_contents
            .entry(group)
            .or_default()
            .insert(content.trim_matches(js_whitespace).to_owned())
        {
            continue;
        }
        let digest = sha1(&content)?;
        contents.push(Loaded {
            file,
            content,
            digest,
        });
    }
    Ok(contents)
}

fn baseline_section(item: &Loaded<'_>) -> String {
    format!(
        "Instructions from: {}\n\n{}",
        item.file.display, item.content
    )
}

fn js_whitespace(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn sha1(content: &str) -> io::Result<String> {
    let len = u32::try_from(content.len())
        .map_err(|_| unsupported("instruction file exceeds SHA-1 input limit"))?;
    let mut digest = [0; 20];
    // BCrypt's Windows SHA-1 pseudo-handle takes a borrowed input and writes exactly 20 bytes.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA1_ALG_HANDLE,
            std::ptr::null(),
            0,
            content.as_ptr(),
            len,
            digest.as_mut_ptr(),
            20,
        )
    };
    if status != 0 {
        return Err(unsupported("Windows SHA-1 provider unavailable"));
    }
    Ok(encode_hex(&digest))
}

fn removal(change: &Change) -> Change {
    Change {
        action: Action::Remove,
        scope: change.scope.clone(),
        path: change.path.clone(),
        digest: None,
    }
}

fn frame(
    intro: Option<String>,
    sections: impl IntoIterator<Item = String>,
    max_bytes: u64,
) -> io::Result<String> {
    let body = intro
        .into_iter()
        .chain(sections)
        .collect::<Vec<_>>()
        .join("\n\n");
    let framed = format!(
        "<system-reminder>\n{}\n</system-reminder>",
        body.replace("</system-reminder>", "<\\/system-reminder>")
    );
    if framed.len() as u64 > max_bytes {
        return Err(unsupported(
            "workspace instructions need original byte-budget rendering",
        ));
    }
    Ok(framed)
}

fn unsupported(reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("agent-instructions: {reason}"),
    )
}
