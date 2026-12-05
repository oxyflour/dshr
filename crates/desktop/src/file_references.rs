use std::{
    cmp::Reverse,
    collections::{HashMap, VecDeque},
    fs,
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use dshr_agent_core::{
    InteractiveSessions, SessionReferenceEntry, SessionTitle, rank_session_references,
    session_reference_mention,
};
use gpui::{
    AnyElement, Context, Div, EntityInputHandler, Hsla, PathBuilder, ScrollHandle, Task, Window,
    canvas, div, point, prelude::*, px,
};
use regex::Regex;
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName};
use serde_json::Value;

use super::{
    Conversation, TurnScope,
    composer_references::{DraftReference, ReferenceKind},
    session_commands::SlashKey,
};

static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"@"[^"\r\n]+"|@\S+"#).expect("file reference grammar"));

pub(super) fn sent_references(text: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    REFERENCE.find_iter(text).filter_map(|matched| {
        let token = matched.as_str();
        if token.starts_with("@[")
            || text[..matched.start()]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_whitespace())
        {
            return None;
        }
        let (raw, path) = if let Some(quoted) = token.strip_prefix("@\"") {
            (token, quoted.strip_suffix('"')?)
        } else {
            let raw = token.trim_end_matches([
                '.', ',', ';', ':', '!', '?', '，', '。', '；', '：', '！', '？',
            ]);
            (raw, raw.strip_prefix('@')?)
        };
        (!path.is_empty()).then_some((matched.start()..matched.start() + raw.len(), path))
    })
}

pub(super) fn session_reference_labels(event: &Value) -> Vec<String> {
    event["data"]["source"]["references"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|reference| {
            reference["label"]
                .as_str()
                .filter(|label| !label.is_empty())
        })
        .map(str::to_owned)
        .collect()
}

const EXCLUDED: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "target",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
];

#[derive(Clone, Debug, Eq, PartialEq)]
struct Token {
    range: Range<usize>,
    query: String,
    quoted: bool,
    separator_follows: bool,
}

fn active_token(line: &str, cursor: usize) -> Option<Token> {
    let mut offset = 0;
    let prefix = line.get(
        ..line
            .char_indices()
            .find_map(|(index, ch)| {
                let at_cursor = offset == cursor;
                offset += ch.len_utf16();
                at_cursor.then_some(index)
            })
            .or_else(|| (offset == cursor).then_some(line.len()))?,
    )?;
    let current = prefix.rsplit(['\r', '\n']).next()?;
    let at_boundary = |index| {
        current[..index]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace)
    };
    let quoted = current
        .rmatch_indices("@\"")
        .find(|&(index, _)| at_boundary(index) && !current[index + 2..].contains('"'));
    let (token, query, quoted) = if let Some((index, _)) = quoted {
        (&current[index..], &current[index + 2..], true)
    } else {
        let token = current.rsplit(char::is_whitespace).next()?;
        (token, token.strip_prefix('@')?, false)
    };
    Some(Token {
        range: cursor - token.encode_utf16().count()..cursor,
        query: query.to_owned(),
        quoted,
        separator_follows: line[prefix.len()..].starts_with(' '),
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Candidate {
    path: String,
    directory: bool,
}

#[derive(Clone)]
enum MenuCandidate {
    File(Candidate),
    Session {
        entry: SessionReferenceEntry,
        child: bool,
    },
}

enum ReferenceChoice {
    Drill(String),
    Insert(DraftReference),
}

impl MenuCandidate {
    fn section(&self) -> &'static str {
        match self {
            Self::File(_) => "文件与文件夹",
            Self::Session { child: true, .. } => "子智能体",
            Self::Session { child: false, .. } => "对话",
        }
    }

    fn directory(&self) -> bool {
        matches!(self, Self::File(item) if item.directory)
    }
}

#[derive(Default)]
struct ReferenceCatalog {
    entries: Option<(Instant, Arc<[SessionReferenceEntry]>)>,
}

fn reference_catalog(
    cache: &Mutex<ReferenceCatalog>,
    root: &Path,
    titles: &HashMap<String, SessionTitle>,
) -> Option<Arc<[SessionReferenceEntry]>> {
    let mut cache = cache.lock().ok()?;
    if let Some((loaded, entries)) = &cache.entries
        && loaded.elapsed() < Duration::from_secs(15)
    {
        return Some(entries.clone());
    }
    crate::compatibility_host::desktop_installation().ok()?;
    let store = InteractiveSessions::open(root).ok()?;
    let entries: Arc<[_]> = store.reference_catalog(titles).ok()?.into();
    cache.entries = Some((Instant::now(), entries.clone()));
    Some(entries)
}

fn matching_sessions(
    entries: &[SessionReferenceEntry],
    root: &Path,
    session: &str,
    query: &str,
) -> Vec<MenuCandidate> {
    let matches = rank_session_references(entries, root, session, query, 50);
    let mut matches = matches
        .into_iter()
        .map(|entry| MenuCandidate::Session {
            child: entry.parent.as_deref() == Some(session),
            entry: entry.clone(),
        })
        .collect::<Vec<_>>();
    matches.sort_by_key(|entry| !matches!(entry, MenuCandidate::Session { child: true, .. }));
    matches
}

fn session_reference_detail(
    entry: &SessionReferenceEntry,
    workspace: Option<&Path>,
    now: u64,
) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const MONTH: u64 = 30 * DAY;
    const YEAR: u64 = 365 * DAY;
    let seconds = now.saturating_sub(entry.updated_at) / 1_000;
    let age = match seconds {
        seconds if seconds < MINUTE => "刚刚".to_owned(),
        seconds if seconds < HOUR => format!("{}分钟", seconds / MINUTE),
        seconds if seconds < DAY => format!("{}小时", seconds / HOUR),
        seconds if seconds < MONTH => format!("{}天", seconds / DAY),
        seconds if seconds < YEAR => format!("{}个月", seconds / MONTH),
        seconds => format!("{}年", seconds / YEAR),
    };
    match entry.cwd.as_deref() {
        Some(cwd) if Some(cwd) == workspace => age,
        Some(cwd) => format!("{} · {age}", cwd.display()),
        None => format!("（无工作目录） · {age}"),
    }
}

fn session_reference_icon(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let at = |x, y| bounds.origin + point(px(x), px(y));
            let mut bubble = PathBuilder::stroke(px(1.));
            bubble.move_to(at(2.7, 9.3));
            bubble.cubic_bezier_to(at(7., 1.5), at(0., 6.2), at(2.6, 1.5));
            bubble.cubic_bezier_to(at(12.5, 7.), at(10.3, 1.5), at(12.5, 3.8));
            bubble.cubic_bezier_to(at(5.2, 12.), at(12.5, 10.8), at(8.7, 13.2));
            bubble.line_to(at(1.5, 12.6));
            bubble.close();
            bubble.move_to(at(4.7, 5.8));
            bubble.line_to(at(9.3, 5.8));
            bubble.move_to(at(4.7, 8.1));
            bubble.line_to(at(7.9, 8.1));
            if let Ok(bubble) = bubble.build() {
                window.paint_path(bubble, color);
            }
        },
    )
    .size(px(14.))
    .flex_none()
    .into_any_element()
}

impl Candidate {
    fn mention(&self, quoted: bool, drill: bool) -> Option<String> {
        if self.path.contains(|ch: char| ch.is_control() || ch == '"') {
            return None;
        }
        let slash = if self.directory { "/" } else { "" };
        Some(if quoted || self.path.contains(char::is_whitespace) {
            let closing = if drill { "" } else { "\"" };
            format!("@\"{}{slash}{closing}", self.path)
        } else {
            format!("@{}{slash}", self.path)
        })
    }
}

#[derive(Default)]
struct Index {
    listing: Option<(PathBuf, Instant, Arc<[Candidate]>)>,
}

impl Index {
    fn search(index: &Mutex<Self>, root: &Path, query: &str) -> Vec<Candidate> {
        let query = query.replace('\\', "/");
        if query.starts_with('/') || query.as_bytes().get(1) == Some(&b':') {
            return Vec::new();
        }
        if let Some((directory, fragment)) = query.rsplit_once('/') {
            let Some(path) = workspace_directory(root, directory) else {
                return Vec::new();
            };
            let prefix = &query[..directory.len() + 1];
            return rank(
                entries(&path, prefix).iter(),
                fragment,
                !fragment.starts_with('.'),
                prefix,
            );
        }
        if query.is_empty() {
            return rank(entries(root, "").iter(), "", true, "");
        }
        let Ok(mut cache) = index.lock() else {
            return Vec::new();
        };
        if cache
            .listing
            .as_ref()
            .is_some_and(|(cached_root, time, _)| {
                cached_root != root || time.elapsed() > Duration::from_secs(15)
            })
        {
            cache.listing = None;
        }
        let listing = cache
            .listing
            .get_or_insert_with(|| (root.to_owned(), Instant::now(), scan_workspace(root).into()))
            .2
            .clone();
        drop(cache);
        rank(listing.iter(), &query, !query.starts_with('.'), "")
    }
}

fn workspace_directory(root: &Path, directory: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for component in Path::new(directory).components() {
        match component {
            Component::Normal(name) if !EXCLUDED.iter().any(|excluded| name == *excluded) => {
                relative.push(name)
            }
            Component::CurDir => {}
            Component::ParentDir if relative.pop() => {}
            _ => return None,
        }
    }
    let mut absolute = root.to_path_buf();
    for child in relative.components() {
        absolute.push(child);
        let metadata = fs::symlink_metadata(&absolute).ok()?;
        if !metadata.is_dir() {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
    }
    Some(absolute)
}

fn entries(directory: &Path, prefix: &str) -> Vec<Candidate> {
    let mut items = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let kind = entry.file_type().ok()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if entry.metadata().ok()?.file_attributes() & 0x400 != 0 {
                    return None;
                }
            }
            if kind.is_dir() && EXCLUDED.contains(&name.as_str())
                || !kind.is_file() && !kind.is_dir()
            {
                return None;
            }
            Some(Candidate {
                path: format!("{prefix}{name}"),
                directory: kind.is_dir(),
            })
        })
        .collect::<Vec<_>>();
    items.sort_unstable_by(|a, b| a.path.encode_utf16().cmp(b.path.encode_utf16()));
    items
}

fn scan_workspace(root: &Path) -> Vec<Candidate> {
    let mut listing = Vec::new();
    let mut directories = VecDeque::from([String::new()]);
    while let Some(directory) = directories.pop_front() {
        for item in entries(&root.join(&directory), &directory) {
            if item.directory {
                directories.push_back(format!("{}/", item.path));
            }
            listing.push(item);
            if listing.len() == 50_000 {
                return listing;
            }
        }
    }
    listing
}

fn rank<'a>(
    candidates: impl Iterator<Item = &'a Candidate>,
    fragment: &str,
    hide_dots: bool,
    prefix: &str,
) -> Vec<Candidate> {
    let needle = fragment.to_lowercase();
    let mut ranked = candidates
        .filter_map(|item| {
            if hide_dots
                && item.path[prefix.len()..]
                    .split('/')
                    .any(|part| part.starts_with('.'))
            {
                return None;
            }
            item.mention(false, false)?;
            Some((Reverse(score(item, &needle)?), !item.directory, item))
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| {
                if needle.is_empty() {
                    return std::cmp::Ordering::Equal;
                }
                a.2.path
                    .encode_utf16()
                    .count()
                    .cmp(&b.2.path.encode_utf16().count())
            })
            .then_with(|| a.2.path.encode_utf16().cmp(b.2.path.encode_utf16()))
    });
    ranked
        .into_iter()
        .take(20)
        .map(|(_, _, item)| item.clone())
        .collect()
}

fn score(item: &Candidate, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let path = item.path.to_lowercase();
    let name = path.rsplit('/').next()?;
    let bonus = if item.directory { 25 } else { 0 };
    let score = if name == needle {
        1_000
    } else if name.starts_with(needle) {
        900
    } else if name.contains(needle) {
        700
    } else if path.contains(needle) {
        500
    } else {
        let mut path = path.as_str();
        let mut gap = 0;
        for wanted in needle.chars() {
            let found = path.find(wanted)?;
            gap += path[..found].encode_utf16().count();
            path = &path[found + wanted.len_utf8()..];
        }
        300 + 100_usize.saturating_sub(gap)
    };
    Some(score + bonus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the composer in a hidden Windows GPUI window"]
    fn accelerated_enter_accepts_the_highlighted_reference_before_submitting() {
        let fixture = tempfile::tempdir().unwrap();
        let completed = std::rc::Rc::new(std::cell::Cell::new(false));
        let checked = completed.clone();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                let view = app
                    .open_window(
                        gpui::WindowOptions {
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, app| {
                            app.new(|cx| {
                                Conversation::with_location(
                                    Ok(fixture.path().join("dshr")),
                                    Ok(fixture.path().to_owned()),
                                    cx,
                                )
                            })
                        },
                    )
                    .unwrap();
                view.update(app, |this, window, cx| {
                    this.composer.update(cx, |input, cx| {
                        input.replace_text_in_range(None, "Check @note", window, cx);
                    });
                    this.reference_menu = ReferenceMenu {
                        scope: this.selected_scope(),
                        working_directory: this.working_directory.clone(),
                        token: this.composer_reference(window, cx),
                        candidates: vec![MenuCandidate::File(Candidate {
                            path: "note.md".into(),
                            directory: false,
                        })],
                        ..Default::default()
                    };
                    assert!(this.reference_menu.token.is_some());
                    this.submit_key(true, window, cx);
                    assert_eq!(this.composer_draft(cx).serialized(), "Check @note.md ");
                    assert!(this.cancellation.is_none());
                })
                .unwrap();
                checked.set(true);
                app.quit();
            });
        assert!(completed.get());
    }

    #[test]
    fn reference_candidates_exclude_self_and_prioritize_the_current_tree() {
        let entry = |id: &str, cwd: &str, parent: Option<&str>, created_at| SessionReferenceEntry {
            id: id.to_owned(),
            cwd: Some(PathBuf::from(cwd)),
            title: "Report".into(),
            display_title: if id == "child" {
                "Research section".into()
            } else {
                id.to_owned()
            },
            parent: parent.map(str::to_owned),
            created_at,
            updated_at: created_at,
        };
        let history = [
            entry("other", "elsewhere", None, 3),
            entry("root", "here", None, 1),
            entry("child", "here", Some("root"), 2),
            entry("neighbor", "here", None, 4),
            entry("nested", "here", Some("child"), 5),
        ];
        let found = matching_sessions(&history, Path::new("here"), "root", "report");
        let labels = found
            .iter()
            .filter_map(|item| match item {
                MenuCandidate::Session { entry, child } => {
                    Some((entry.display_title.as_str(), *child))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                ("Research section", true),
                ("nested", false),
                ("neighbor", false),
                ("other", false)
            ]
        );
        assert!(matching_sessions(&history, Path::new("here"), "root", "research").len() == 1);
    }

    #[test]
    fn session_reference_detail_uses_prompt_age_and_cross_workspace_path() {
        let mut entry = SessionReferenceEntry {
            id: "source".into(),
            cwd: Some(PathBuf::from("here")),
            title: "Report".into(),
            display_title: "Report".into(),
            parent: None,
            created_at: 1,
            updated_at: 300_000,
        };
        let workspace = Some(Path::new("here"));
        for (now, age) in [(299_000, "刚刚"), (359_999, "刚刚"), (360_000, "1分钟")] {
            assert_eq!(session_reference_detail(&entry, workspace, now), age);
        }
        let hour_later = entry.updated_at + 3_600_000;
        assert_eq!(
            session_reference_detail(&entry, Some(Path::new("elsewhere")), hour_later),
            "here · 1小时"
        );
        entry.cwd = None;
        assert_eq!(
            session_reference_detail(&entry, workspace, hour_later),
            "（无工作目录） · 1小时"
        );
    }

    #[test]
    fn trigger_is_at_the_utf16_caret_and_respects_token_boundaries() {
        let draft = "🙂 说明 @\"我的 文档/par 此处保留";
        let before = "🙂 说明 @\"我的 文档/par";
        let token = active_token(draft, before.encode_utf16().count()).unwrap();
        assert!(token.quoted);
        assert!(token.separator_follows);
        assert_eq!(token.query, "我的 文档/par");
        assert_eq!(token.range, 6..17);
        assert!(active_token("mail person@example", 19).is_none());
        assert!(active_token(draft, 1).is_none());
    }

    #[test]
    fn only_workspace_paths_are_indexed_and_drilled() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        for name in ["docs folder", "node_modules", ".hidden"] {
            fs::create_dir(root.path().join(name))?;
            fs::write(root.path().join(name).join("read me.md"), "")?;
        }
        fs::write(root.path().join("read.txt"), "")?;
        let index = Mutex::new(Index::default());
        let paths = |query: &str| {
            Index::search(&index, root.path(), query)
                .into_iter()
                .map(|item| item.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(paths("rme"), ["docs folder/read me.md"]);
        assert_eq!(paths("docs folder\\rea"), ["docs folder/read me.md"]);
        assert_eq!(paths(".hidden/read"), [".hidden/read me.md"]);
        assert!(paths("../read").is_empty());
        assert!(paths("/read").is_empty());
        assert!(paths("node_modules/read").is_empty());
        Ok(())
    }

    #[test]
    fn folder_drill_and_sent_reference_grammar() {
        let directory = Candidate {
            path: "my folder".into(),
            directory: true,
        };
        assert_eq!(
            directory.mention(false, true).as_deref(),
            Some("@\"my folder/")
        );
        assert_eq!(
            directory.mention(false, false).as_deref(),
            Some("@\"my folder/\"")
        );
        let text = "mail@example.test @\"my folder/notes.txt\"， @docs/ @plain.rs! @[label](dsh-session:Zm9v)";
        let references = sent_references(text)
            .map(|(range, path)| (&text[range], path))
            .collect::<Vec<_>>();
        assert_eq!(
            references,
            [
                ("@\"my folder/notes.txt\"", "my folder/notes.txt"),
                ("@docs/", "docs/"),
                ("@plain.rs", "plain.rs"),
            ]
        );
    }
}

#[derive(Default)]
pub(super) struct ReferenceMenu {
    scope: Option<TurnScope>,
    working_directory: Option<PathBuf>,
    token: Option<Token>,
    dismissed: bool,
    drilled: bool,
    candidates: Vec<MenuCandidate>,
    selected: usize,
    scroll: ScrollHandle,
    index: Arc<Mutex<Index>>,
    sessions: Arc<Mutex<ReferenceCatalog>>,
    lookup: Option<Task<()>>,
}

impl Conversation {
    fn composer_reference(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Token> {
        if !self.ui_preferences.references.ui
            || self.loading
            || self.closing
            || self.is_archived()
            || self.attachments.choosing
        {
            return None;
        }
        self.composer
            .update(cx, |input, cx| {
                let selection = input.selected_text_range(false, window, cx)?;
                if !selection.range.is_empty() || input.marked_text_range(window, cx).is_some() {
                    return None;
                }
                active_token(input.text().as_ref(), selection.range.start)
            })
            .filter(|token| !self.composer_text.intersects(token.range.clone()))
    }

    pub(super) fn refresh_reference_menu(&mut self, cx: &mut Context<Self>) {
        let menu = &mut self.reference_menu;
        menu.lookup = None;
        menu.token = None;
        menu.candidates.clear();
        menu.drilled &= self.ui_preferences.references.files;
        if let Some(window) = self.main_window {
            let view = cx.weak_entity();
            cx.defer(move |app| {
                let _ = window.update(app, |_, window, app| {
                    let _ = view.update(app, |this, cx| this.update_reference_menu(window, cx));
                });
            });
        }
    }

    pub(super) fn update_reference_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scope = self.selected_scope();
        let token = self.composer_reference(window, cx);
        let catalog = self
            .data_home
            .as_ref()
            .ok()
            .map(|home| home.join("sessions"));
        let menu = &mut self.reference_menu;
        if menu.scope != scope || menu.working_directory != self.working_directory {
            *menu = ReferenceMenu {
                scope: scope.clone(),
                working_directory: self.working_directory.clone(),
                sessions: menu.sessions.clone(),
                ..Default::default()
            };
        }
        if menu.token == token {
            return;
        }
        menu.lookup = None;
        menu.dismissed = false;
        menu.selected = 0;
        menu.scroll = ScrollHandle::new();
        menu.candidates.clear();
        menu.token = token.clone();
        let (Some((root, session)), Some(token)) = (scope, token) else {
            menu.drilled = false;
            return;
        };
        let sources = self.ui_preferences.references;
        let lookup_sessions = sources.sessions && !token.quoted;
        if !sources.files && !lookup_sessions {
            return;
        }
        let index = menu.index.clone();
        let directory = menu.working_directory.clone();
        let sessions = menu.sessions.clone();
        let titles = self.titles.clone();
        let task = cx.background_executor().spawn(async move {
            let mut candidates = if sources.files {
                let current = directory.filter(|directory| {
                    directory.is_dir()
                        && directory
                            .canonicalize()
                            .ok()
                            .zip(root.canonicalize().ok())
                            .is_some_and(|(current, workspace)| current.starts_with(workspace))
                });
                Index::search(&index, current.as_deref().unwrap_or(&root), &token.query)
                    .into_iter()
                    .map(MenuCandidate::File)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            if lookup_sessions
                && let Some(store) = catalog
                && let Some(entries) = reference_catalog(&sessions, &store, &titles)
            {
                candidates.extend(matching_sessions(&entries, &root, &session, &token.query));
            }
            candidates
        });
        menu.lookup = Some(cx.spawn(async move |view, cx| {
            let candidates = task.await;
            let _ = view.update(cx, |this, cx| {
                this.reference_menu.lookup = None;
                this.reference_menu.candidates = candidates;
                cx.notify();
            });
        }));
    }

    fn choose_reference(
        &mut self,
        choice: ReferenceChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(token) = self.composer_reference(window, cx) else {
            return;
        };
        if self.reference_menu.token.as_ref() != Some(&token)
            || self.reference_menu.scope != self.selected_scope()
            || self.reference_menu.working_directory != self.working_directory
        {
            return;
        }
        window.focus(self.composer.read(cx).focus_handle_ref());
        let drill = matches!(choice, ReferenceChoice::Drill(_));
        self.reference_menu.drilled = drill;
        match choice {
            ReferenceChoice::Drill(text) => {
                self.composer.update(cx, |input, cx| {
                    input.replace_text_in_range(Some(token.range), &text, window, cx);
                });
            }
            ReferenceChoice::Insert(reference) => {
                self.insert_draft_reference(
                    token.range,
                    reference,
                    token.separator_follows,
                    window,
                    cx,
                );
            }
        }
        // Rok UI announces this edit independently. Update now too so a second
        // keypress can't pick from the previous candidate list.
        self.update_reference_menu(window, cx);
        if !drill {
            self.reference_menu.dismissed = true;
        }
        cx.notify();
    }

    fn pick_reference(
        &mut self,
        item: &MenuCandidate,
        drill: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(token) = self.reference_menu.token.as_ref() else {
            return;
        };
        let reference = match item {
            MenuCandidate::File(item) if self.ui_preferences.references.files => {
                let Some(mention) = item.mention(token.quoted, drill) else {
                    return;
                };
                if drill {
                    self.choose_reference(ReferenceChoice::Drill(mention), window, cx);
                    return;
                }
                let name = item.path.rsplit('/').next().unwrap_or(&item.path);
                DraftReference {
                    label: if item.directory {
                        format!("{name}/")
                    } else {
                        name.to_owned()
                    },
                    mention,
                    kind: if item.directory {
                        ReferenceKind::Folder
                    } else {
                        ReferenceKind::File(item.path.clone())
                    },
                }
            }
            MenuCandidate::Session { entry, .. } if self.ui_preferences.references.sessions => {
                DraftReference {
                    label: entry.display_title.clone(),
                    mention: session_reference_mention(&entry.id, &entry.display_title),
                    kind: ReferenceKind::Session,
                }
            }
            _ => return,
        };
        self.choose_reference(ReferenceChoice::Insert(reference), window, cx);
    }

    pub(super) fn reference_key(
        &mut self,
        key: SlashKey,
        settle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.update_reference_menu(window, cx);
        let menu = &mut self.reference_menu;
        if menu.dismissed || (menu.lookup.is_none() && menu.candidates.is_empty()) {
            return false;
        }
        let count = menu.candidates.len();
        match key {
            SlashKey::Dismiss => menu.dismissed = true,
            SlashKey::Previous if count > 0 => menu.selected = (menu.selected + count - 1) % count,
            SlashKey::Next if count > 0 => menu.selected = (menu.selected + 1) % count,
            SlashKey::Accept => {
                if let Some(item) = menu.candidates.get(menu.selected).cloned() {
                    self.pick_reference(&item, !settle && item.directory(), window, cx);
                }
                return true;
            }
            _ => return true,
        }
        menu.scroll.scroll_to_item(menu.selected);
        cx.notify();
        true
    }

    pub(super) fn render_reference_menu(
        &self,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let menu = &self.reference_menu;
        let token = menu.token.as_ref()?;
        if !focused
            || menu.dismissed
            || self.loading
            || self.closing
            || self.is_archived()
            || menu.scope != self.selected_scope()
            || menu.working_directory != self.working_directory
            || (menu.lookup.is_none() && menu.candidates.is_empty() && !menu.drilled)
        {
            return None;
        }
        let colors = cx.theme().colors.clone();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let workspace = menu.scope.as_ref().map(|(root, _)| root.as_path());
        let mut panel = div()
            .flex()
            .flex_col()
            .p_1()
            .gap_1()
            .w_full()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(colors.popover)
            .text_color(colors.popover_foreground);
        if let Some((directory, _)) = token.query.rsplit_once('/').filter(|_| menu.drilled) {
            let mut trail = div().flex().items_center().gap_1().overflow_hidden();
            let quoted = token.quoted;
            let root = if quoted { "@\"" } else { "@" };
            trail = trail.child(
                Button::new("reference-root")
                    .label("工作区")
                    .ghost()
                    .small()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_reference(ReferenceChoice::Drill(root.to_owned()), window, cx);
                    })),
            );
            let mut path = String::new();
            for (index, part) in directory
                .split('/')
                .filter(|part| !part.is_empty())
                .enumerate()
            {
                path.push_str(part);
                path.push('/');
                let text = format!("{root}{path}");
                trail = trail.child(
                    Button::new(("reference-directory", index))
                        .label(part.to_owned())
                        .ghost()
                        .small()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_reference(ReferenceChoice::Drill(text.clone()), window, cx);
                        })),
                );
            }
            panel = panel.child(trail);
        }
        let rows = div()
            .id("reference-rows")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(232.))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .children(
                menu.candidates
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(index, item)| {
                        let section = item.section();
                        let (label, detail, tooltip, icon) = match &item {
                            MenuCandidate::File(file) => {
                                let (parent, name) =
                                    file.path.rsplit_once('/').unwrap_or(("", &file.path));
                                let label = if file.directory {
                                    format!("{name}/")
                                } else {
                                    name.to_owned()
                                };
                                let icon = if file.directory {
                                    IconName::Folder
                                } else {
                                    IconName::File
                                };
                                (
                                    label,
                                    (!menu.drilled)
                                        .then(|| parent.to_owned())
                                        .unwrap_or_default(),
                                    file.path.clone(),
                                    Icon::new(icon).size(px(14.)).into_any_element(),
                                )
                            }
                            MenuCandidate::Session { entry, .. } => (
                                entry.display_title.clone(),
                                session_reference_detail(entry, workspace, now),
                                entry.id.clone(),
                                session_reference_icon(colors.popover_foreground),
                            ),
                        };
                        let drill = item.directory().then(|| {
                            let item = item.clone();
                            Button::new(("reference-drill", index))
                                .icon(IconName::ChevronRight)
                                .tooltip("展开文件夹")
                                .ghost()
                                .small()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_reference(&item, true, window, cx);
                                }))
                        });
                        let button = Button::new(("reference-pick", index))
                            .child(
                                div()
                                    .flex()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(icon)
                                    .child(div().truncate().child(label)),
                            )
                            .small()
                            .w_full()
                            .tooltip(tooltip)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_reference(&item, false, window, cx);
                            }));
                        let row = div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(index == menu.selected, |row| {
                                row.bg(colors.secondary).rounded_md()
                            })
                            .child(div().min_w_0().flex_1().child(button.ghost()))
                            .when(!detail.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .max_w(px(150.))
                                        .truncate()
                                        .child(detail),
                                )
                            })
                            .children(drill);
                        div()
                            .flex()
                            .flex_col()
                            .when(
                                index == 0 || menu.candidates[index - 1].section() != section,
                                |group| {
                                    group.child(
                                        div()
                                            .px_2()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(section),
                                    )
                                },
                            )
                            .child(row)
                    }),
            );
        Some(panel.child(rows).when(menu.candidates.is_empty(), |panel| {
            panel.child(
                div()
                    .px_2()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(if menu.lookup.is_some() {
                        "正在查找引用…"
                    } else {
                        "没有匹配的引用"
                    }),
            )
        }))
    }
}
