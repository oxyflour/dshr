use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use dshr_agent_core::{Cancellation, InteractiveSessions, SessionQuery, SessionTitle};
use gpui::{
    App, Context, Div, Entity, KeyBinding, SharedString, Subscription, Window, div, prelude::*,
};
use rok_ui::prelude::{ActiveTheme, Button, IconName, Input, InputEvent, InputState};
use serde_json::json;
use tokio::sync::Mutex;

use crate::{
    compatibility_host::desktop_installation,
    workspace_state::{ArchiveFilter, WorkspaceState},
};

use super::{Conversation, background_turns::sidebar_status_dot, folder_label};

const RESULT_LIMIT: usize = 20;
const QUERY_LIMIT: usize = 500;
const SEARCH_PROVIDER_CALL_LIMIT: usize = 100;

gpui::actions!(dshr_session_search, [SearchSessions, CloseSessionSearch]);

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([
        KeyBinding::new(
            "secondary-k",
            SearchSessions,
            Some("DshrConversation && !HostedShortcuts"),
        ),
        KeyBinding::new(
            "escape",
            CloseSessionSearch,
            Some("DshrSessionSearch > RokUiInput"),
        ),
    ]);
}

#[derive(Default)]
pub(super) struct SessionSearch {
    open: Option<SearchPanel>,
    worker: Arc<Mutex<Option<SessionQuery>>>,
}

impl SessionSearch {
    pub(super) fn has_query(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|panel| !panel.query.is_empty())
    }
}

struct SearchPanel {
    input: Entity<InputState>,
    _changed: Subscription,
    focus: bool,
    catalog: Option<io::Result<Vec<SearchSession>>>,
    query: String,
    request: Cancellation,
    content: Option<io::Result<SearchPage>>,
}

impl Drop for SearchPanel {
    fn drop(&mut self) {
        self.request.cancel();
    }
}

struct SearchSession {
    id: String,
    workspace: PathBuf,
    title: Option<SessionTitle>,
    updated_at: u64,
}

#[derive(Default)]
struct SearchPage {
    matches: Vec<(String, String)>,
    has_more: bool,
}

fn load_catalog(store: &InteractiveSessions) -> io::Result<Vec<SearchSession>> {
    let mut catalog = Vec::new();
    for entry in store.list()? {
        let log = match store.committed_log(&entry.workspace, &entry.id) {
            Ok(log) => log,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidData
                        | io::ErrorKind::Unsupported
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        let mut messages = log.events().iter().rev().filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("user/message" | "assistant/message")
            )
        });
        let Some(last_message) = messages.next() else {
            continue;
        };
        let last_prompt = if last_message["type"] == "user/message" {
            Some(last_message)
        } else {
            messages.find(|event| event["type"] == "user/message")
        };
        catalog.push(SearchSession {
            id: entry.id,
            workspace: entry.workspace,
            title: log.events().iter().rev().find_map(SessionTitle::from_event),
            updated_at: entry.created_at.max(
                last_prompt
                    .and_then(|event| event["time"].as_u64())
                    .unwrap_or(0),
            ),
        });
    }
    catalog.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
    Ok(catalog)
}

fn sanitize_query(raw: &str) -> String {
    let mut units = 0;
    raw.chars()
        .filter(|character| *character != '\0')
        .take_while(|character| {
            units += character.len_utf16();
            units <= QUERY_LIMIT
        })
        .collect()
}

fn visible_session_ids(
    catalog: &[SearchSession],
    workspace: &WorkspaceState,
    archive_filter: ArchiveFilter,
) -> HashSet<String> {
    catalog
        .iter()
        .filter(|item| archive_filter.includes(workspace.flags(&item.id).archived))
        .map(|item| item.id.clone())
        .collect()
}

fn content_search(
    slot: &mut Option<SessionQuery>,
    home: &Path,
    query: &str,
    allowed: &HashSet<String>,
    request: &Cancellation,
) -> io::Result<SearchPage> {
    if request.is_cancelled() || allowed.is_empty() {
        return Ok(SearchPage::default());
    }
    if slot.is_none() {
        *slot = Some(SessionQuery::open_desktop(
            home.join("sessions"),
            &desktop_installation()?,
            json!({"path": ":memory:", "openAt": "first-search"}),
        )?);
    }
    let result = query_messages(
        slot.as_mut().expect("opened search worker"),
        query,
        allowed,
        request,
    );
    if result.is_err() {
        *slot = None;
    }
    result
}

fn query_messages(
    worker: &mut SessionQuery,
    query: &str,
    allowed: &HashSet<String>,
    request: &Cancellation,
) -> io::Result<SearchPage> {
    let mut page = SearchPage::default();
    let mut accepted = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor: Option<String> = None;
    let mut limit = RESULT_LIMIT;
    for _ in 0..SEARCH_PROVIDER_CALL_LIMIT {
        if request.is_cancelled() {
            return Ok(SearchPage::default());
        }
        let mut args = json!({
            "query": query, "limit": limit,
            "eventFilters": [
                {"kind": "type", "values": ["user/message", "assistant/message"]},
                {"kind": "surface", "values": ["current"]}
            ]
        });
        if let Some(cursor) = &cursor {
            args["cursor"] = json!(cursor);
        }
        let response = worker.execute(json!({"op": "searchSessions", "args": [args]}))?;
        if response["ok"] != true {
            match response["error"]["code"].as_str() {
                Some("SESSION_QUERY_INVALID_LIMIT") if cursor.is_none() && limit > 1 => limit /= 2,
                Some("SESSION_QUERY_STALE_CURSOR") if cursor.is_some() => {
                    cursor = None;
                    page = SearchPage::default();
                    accepted.clear();
                    cursors.clear();
                }
                _ => {
                    return Err(io::Error::other(
                        response["error"]["message"]
                            .as_str()
                            .unwrap_or("session search failed"),
                    ));
                }
            }
            continue;
        }
        let items = response["result"]["items"]
            .as_array()
            .filter(|rows| rows.len() <= limit)
            .ok_or_else(|| io::Error::other("invalid session search page"))?;
        for item in items {
            let Some(id) = item["header"]["id"].as_str() else {
                continue;
            };
            let best = &item["bestMatch"];
            if !allowed.contains(id)
                || best["sessionId"] != id
                || best["surface"] != "current"
                || !matches!(
                    best["type"].as_str(),
                    Some("user/message" | "assistant/message")
                )
                || !accepted.insert(id.to_owned())
            {
                continue;
            }
            if page.matches.len() == RESULT_LIMIT {
                page.has_more = true;
                return Ok(page);
            }
            let snippet = best["snippet"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(240)
                .collect();
            page.matches.push((id.to_owned(), snippet));
        }
        let Some(next) = response["result"]["nextCursor"].as_str() else {
            return Ok(page);
        };
        if !cursors.insert(next.to_owned()) {
            return Err(io::Error::other("session search cursor repeated"));
        }
        cursor = Some(next.to_owned());
    }
    Err(io::Error::other("session search exceeded its page budget"))
}

impl Conversation {
    pub(super) fn workspace_content_search(
        &self,
        query: &str,
        cancel: Cancellation,
        cx: &Context<Self>,
    ) -> gpui::Task<io::Result<serde_json::Value>> {
        let query = sanitize_query(query).trim().to_owned();
        let home = self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .cloned();
        let allowed = self.sessions.iter().map(|entry| entry.id.clone()).collect();
        let worker = self.session_search.worker.clone();
        cx.background_executor().spawn(async move {
            let mut slot = worker.lock().await;
            let page = content_search(&mut slot, &home?, &query, &allowed, &cancel)?;
            let items: Vec<_> = page
                .matches
                .into_iter()
                .map(|(id, text)| json!({"sessionId":id, "snippet":text}))
                .collect();
            Ok(json!({"items":items, "hasMore":page.has_more}))
        })
    }

    pub(super) fn open_session_search(&mut self, cx: &mut Context<Self>) {
        self.reveal_left_sidebar(cx);
        if self.react_workspace.request_search() {
            self.close_session_search(cx);
            return;
        }
        if let Some(panel) = &mut self.session_search.open {
            panel.focus = true;
            cx.notify();
            return;
        }
        let store = self.store();
        let input = cx.new(|cx| InputState::new(cx).with_placeholder("搜索会话名称"));
        let changed = cx.subscribe(&input, |this, _, event, cx| {
            if let InputEvent::Changed(text) = event {
                this.change_session_search(text, cx);
            }
        });
        self.session_search.open = Some(SearchPanel {
            input: input.clone(),
            _changed: changed,
            focus: true,
            catalog: None,
            query: String::new(),
            request: Cancellation::default(),
            content: None,
        });
        let task = cx
            .background_executor()
            .spawn(async move { load_catalog(&store?) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if let Some(panel) = &mut this.session_search.open
                    && panel.input == input
                {
                    panel.catalog = Some(result);
                    this.start_session_search(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_session_search(&mut self, cx: &mut Context<Self>) {
        self.session_search.open = None;
        cx.notify();
    }

    fn change_session_search(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.session_search.open else {
            return;
        };
        let sanitized = sanitize_query(text);
        if sanitized != text {
            panel
                .input
                .update(cx, |input, cx| input.set_text(sanitized.clone(), cx));
        }
        let query = sanitized.trim().to_owned();
        if panel.query != query {
            panel.query = query;
            self.start_session_search(cx);
        }
    }

    pub(super) fn start_session_search(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.session_search.open else {
            return;
        };
        panel.request.cancel();
        panel.request = Cancellation::default();
        panel.content = None;
        cx.notify();
        let (Some(Ok(catalog)), Ok(home)) = (&panel.catalog, &self.data_home) else {
            return;
        };
        if panel.query.is_empty() {
            return;
        }
        let allowed = visible_session_ids(catalog, &self.workspace_state, self.archive_filter);
        let home = home.clone();
        let query = panel.query.clone();
        let request = panel.request.clone();
        let worker = self.session_search.worker.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            executor.timer(Duration::from_millis(250)).await;
            if request.is_cancelled() {
                return;
            }
            let cancel = request.clone();
            let result = executor
                .spawn(async move {
                    let mut slot = worker.lock().await;
                    content_search(&mut slot, &home, &query, &allowed, &cancel)
                })
                .await;
            if !request.is_cancelled() {
                let _ = view.update(cx, |this, cx| {
                    if let Some(panel) = &mut this.session_search.open {
                        panel.content = Some(result);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn session_search_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if let Some(panel) = &mut self.session_search.open
            && std::mem::take(&mut panel.focus)
        {
            window.focus(panel.input.read(cx).focus_handle_ref());
        }
        let panel = self.session_search.open.as_ref()?;
        let colors = cx.theme().colors.clone();
        let mut view = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .key_context("DshrSessionSearch")
            .on_action(
                cx.listener(|this, _: &CloseSessionSearch, _, cx| this.close_session_search(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(&panel.input)))
                    .child(
                        Button::new("close-session-search")
                            .icon(IconName::Close)
                            .tooltip("关闭搜索")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.close_session_search(cx))),
                    ),
            );
        if panel.query.is_empty() {
            return Some(view);
        }
        view = view.flex_1();
        let note = |text: &'static str| {
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(text)
        };
        let catalog = match &panel.catalog {
            Some(Ok(catalog)) => catalog,
            Some(Err(_)) => return Some(view.child(note("无法读取会话列表"))),
            None => return Some(view.child(note("正在读取会话…"))),
        };
        let empty = SearchPage::default();
        let content = panel
            .content
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .unwrap_or(&empty);
        let (hits, has_more) = merge_results(
            catalog,
            &self.workspace_state,
            self.archive_filter,
            &panel.query,
            content,
            |item| {
                self.title_for(&item.id)
                    .or_else(|| item.title.as_ref().map(|title| title.title.as_str()))
                    .unwrap_or("未命名")
            },
        );
        let mut rows = div()
            .id("session-search-results")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (item, snippet) in &hits {
            let title = self
                .title_for(&item.id)
                .or_else(|| item.title.as_ref().map(|title| title.title.as_str()))
                .unwrap_or("未命名")
                .to_owned();
            let (id, workspace) = (item.id.clone(), item.workspace.clone());
            let archived = self.workspace_state.flags(&id).archived;
            let scope = (workspace.clone(), id.clone());
            let selected = self.is_turn_scope(&scope);
            let status = (!archived)
                .then(|| self.navigation_turn_status(&scope))
                .flatten();
            let background_ready = self
                .background_turns
                .get(&scope)
                .is_none_or(|turn| turn.ready());
            let location = folder_label(&workspace);
            let details = div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .truncate()
                        .when(archived, |row| row.text_color(colors.muted_foreground))
                        .child(title.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(colors.muted_foreground)
                        .child(location),
                )
                .children(snippet.map(|text| {
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(colors.muted_foreground)
                        .child(text.to_owned())
                }));
            let tooltip = if archived {
                format!("{title} · 已归档")
            } else if let Some(status) = status {
                format!("{title} · {}", status.label())
            } else {
                title
            };
            let row = Button::new(SharedString::from(format!("session-search-{id}")))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .w_full()
                        .min_w_0()
                        .child(div().pt_2().child(sidebar_status_dot(status, cx)))
                        .child(details),
                )
                .w_full()
                .min_w_0()
                .small()
                .tooltip(tooltip)
                .disabled(!self.can_change_selection() || (!archived && !background_ready));
            let row = if selected && !archived {
                row.outline()
            } else {
                row.ghost()
            };
            let restore = archived.then(|| self.unarchive_sidebar_button(&workspace, &id, cx));
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .child(div().flex_1().min_w_0().child(row.on_click(cx.listener(
                        move |this, _, _, cx| {
                            if !this.workspace_state.flags(&id).archived
                                && this.can_change_selection()
                            {
                                this.close_session_search(cx);
                            }
                            this.open_session(workspace.clone(), id.clone(), cx);
                        },
                    ))))
                    .children(restore),
            );
        }
        view = view.child(rows);
        match &panel.content {
            None => Some(view.child(note("正在搜索会话历史…"))),
            Some(Err(_)) => Some(view.child(note("正文搜索暂不可用"))),
            Some(Ok(_)) if hits.is_empty() => Some(view.child(note("无匹配会话"))),
            Some(Ok(_)) if has_more => {
                Some(view.child(note("仅显示前 20 条结果，请缩小搜索范围。")))
            }
            _ => Some(view),
        }
    }
}

fn merge_results<'a, 'title>(
    catalog: &'a [SearchSession],
    workspace: &WorkspaceState,
    archive_filter: ArchiveFilter,
    query: &str,
    content: &'a SearchPage,
    title: impl Fn(&'a SearchSession) -> &'title str,
) -> (Vec<(&'a SearchSession, Option<&'a str>)>, bool) {
    let query = query.to_lowercase();
    let visible: HashMap<_, _> = catalog
        .iter()
        .filter(|item| archive_filter.includes(workspace.flags(&item.id).archived))
        .map(|item| (item.id.as_str(), item))
        .collect();
    let snippets: HashMap<_, _> = content
        .matches
        .iter()
        .map(|(id, snippet)| (id.as_str(), snippet.as_str()))
        .collect();
    let mut included = HashSet::new();
    let mut rows = Vec::new();
    for item in catalog
        .iter()
        .filter(|item| {
            visible.contains_key(item.id.as_str())
                && [title(item), &folder_label(&item.workspace), &item.id]
                    .into_iter()
                    .any(|text| text.to_lowercase().contains(&query))
        })
        .chain(
            content
                .matches
                .iter()
                .filter_map(|(id, _)| visible.get(id.as_str()).copied()),
        )
    {
        if included.insert(item.id.as_str()) {
            if rows.len() == RESULT_LIMIT {
                return (rows, true);
            }
            rows.push((item, snippets.get(item.id.as_str()).copied()));
        }
    }
    (rows, content.has_more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_keeps_complete_utf16_characters_and_removes_nul() {
        assert_eq!(sanitize_query("中\0文"), "中文");
        assert_eq!(
            sanitize_query(&format!("{}🧪a", "x".repeat(499))),
            "x".repeat(499)
        );
        assert_eq!(
            sanitize_query(&format!("{}🧪a", "x".repeat(498)))
                .encode_utf16()
                .count(),
            500
        );
    }

    #[test]
    #[ignore = "uses the installed locked Windows Desktop bundle"]
    fn installed_sidebar_session_search_reads_original_sqlite_and_refreshes() -> io::Result<()> {
        use dshr_agent_core::{InteractiveTurn, TurnOutcome, run_interactive_turn};

        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let data_dir = home.join("sessions");
        let workspace_a = root.path().join("quartz-workspace");
        let workspace_b = root.path().join("other-workspace");
        let script = root.path().join("reply.json");
        std::fs::create_dir_all(&workspace_a)?;
        std::fs::create_dir_all(&workspace_b)?;
        std::fs::write(&script, r#"[{"text":["Scripted sidebar reply"]}]"#)?;
        let cancellation = Cancellation::default();
        let turn = |workspace: &Path, id: &str, text: &str| -> io::Result<()> {
            let result = run_interactive_turn(
                InteractiveTurn {
                    data_dir: data_dir.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.into(),
                    session_id: id.to_owned(),
                    prompt: text.to_owned(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script.clone()),
                    allowed_tools: Default::default(),
                },
                &cancellation,
                &mut |_| Ok(()),
                None,
            )?;
            assert_eq!(result, TurnOutcome::Completed);
            Ok(())
        };
        turn(&workspace_a, "match-workspace", "An ordinary prompt")?;
        turn(
            &workspace_b,
            "match-title",
            "The quartz rollout was approved",
        )?;
        turn(&workspace_b, "match-text", "The quartz specimen is here")?;
        turn(&workspace_b, "archived-text", "quartz archived specimen")?;
        let store = InteractiveSessions::open(&data_dir)?;
        store.rename(&workspace_b, "match-title", "Quartz rollout", 200)?;
        store.rename(&workspace_b, "match-text", "Specimen", 200)?;
        let flags = WorkspaceState::change(
            &home,
            "archived-text",
            crate::workspace_state::WorkspaceAction::Archive,
        )?;
        let catalog = load_catalog(&store)?;
        let mut worker = None;
        let allowed = visible_session_ids(&catalog, &flags, ArchiveFilter::Hide);
        let before = store.committed_log(&workspace_b, "match-text")?;
        let content = content_search(&mut worker, &home, "quartz", &allowed, &cancellation)?;
        assert_eq!(content.matches.len(), 2);
        assert!(
            content
                .matches
                .iter()
                .any(|(id, snippet)| id == "match-text" && snippet.contains("quartz specimen"))
        );
        assert!(content.matches.iter().any(|(id, _)| id == "match-title"));
        assert_eq!(
            store.committed_log(&workspace_b, "match-text")?.events(),
            before.events()
        );
        let (rows, has_more) = merge_results(
            &catalog,
            &flags,
            ArchiveFilter::Hide,
            "quartz",
            &content,
            |item| item.title.as_ref().map_or("", |title| title.title.as_str()),
        );
        assert!(!has_more);
        assert_eq!(rows.len(), 3);
        assert!(
            rows[..2]
                .iter()
                .any(|(item, _)| item.workspace == workspace_a)
        );
        assert!(
            rows[..2]
                .iter()
                .any(|(item, snippet)| item.id == "match-title" && snippet.is_some())
        );
        assert_eq!(rows[2].0.id, "match-text");
        let all = visible_session_ids(&catalog, &flags, ArchiveFilter::Include);
        let with_archived = content_search(&mut worker, &home, "quartz", &all, &cancellation)?;
        assert!(
            with_archived
                .matches
                .iter()
                .any(|(id, _)| id == "archived-text")
        );
        let archived_only = visible_session_ids(&catalog, &flags, ArchiveFilter::Only);
        let archived_content =
            content_search(&mut worker, &home, "quartz", &archived_only, &cancellation)?;
        assert_eq!(archived_content.matches.len(), 1);
        let (archived_rows, _) = merge_results(
            &catalog,
            &flags,
            ArchiveFilter::Only,
            "quartz",
            &with_archived,
            |item| item.title.as_ref().map_or("", |title| title.title.as_str()),
        );
        assert_eq!(archived_rows.len(), 1);
        assert_eq!(archived_rows[0].0.id, "archived-text");
        let restored = WorkspaceState::change(
            &home,
            "archived-text",
            crate::workspace_state::WorkspaceAction::Unarchive,
        )?;
        let (open_rows, _) = merge_results(
            &catalog,
            &restored,
            ArchiveFilter::Hide,
            "quartz",
            &with_archived,
            |item| item.title.as_ref().map_or("", |title| title.title.as_str()),
        );
        assert!(open_rows.iter().any(|(item, _)| item.id == "archived-text"));
        turn(
            &workspace_a,
            "match-workspace",
            "A newly appended topaz specimen",
        )?;
        let newly_committed = content_search(&mut worker, &home, "topaz", &allowed, &cancellation)?;
        assert_eq!(newly_committed.matches.len(), 1);
        assert_eq!(newly_committed.matches[0].0, "match-workspace");
        worker.unwrap().close();
        Ok(())
    }
}
