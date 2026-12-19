use std::{collections::HashSet, io, path::Path, sync::Arc};

use dshr_agent_core::{Cancellation, SessionQuery};
use gpui::{App, Context, KeyBinding};
use serde_json::json;
use tokio::sync::Mutex;

use crate::compatibility_host::desktop_installation;

use super::Conversation;

const RESULT_LIMIT: usize = 20;
const QUERY_LIMIT: usize = 500;
const SEARCH_PROVIDER_CALL_LIMIT: usize = 100;

gpui::actions!(dshr_session_search, [SearchSessions]);

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([KeyBinding::new(
        "secondary-k",
        SearchSessions,
        Some("DshrConversation && !HostedShortcuts"),
    )]);
}

#[derive(Default)]
pub(super) struct SessionSearch {
    worker: Arc<Mutex<Option<SessionQuery>>>,
}

#[derive(Default)]
struct SearchPage {
    matches: Vec<(String, String)>,
    has_more: bool,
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
        self.react_workspace.request_search();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_state::{ArchiveFilter, WorkspaceAction, WorkspaceState};
    use dshr_agent_core::InteractiveSessions;

    fn allowed_ids(
        store: &InteractiveSessions,
        workspace: &WorkspaceState,
        filter: ArchiveFilter,
    ) -> io::Result<HashSet<String>> {
        Ok(store
            .list()?
            .into_iter()
            .filter(|entry| filter.includes(workspace.flags(&entry.id).archived))
            .map(|entry| entry.id)
            .collect())
    }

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
            WorkspaceAction::Archive,
        )?;
        let mut worker = None;
        let allowed = allowed_ids(&store, &flags, ArchiveFilter::Hide)?;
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
        let all = allowed_ids(&store, &flags, ArchiveFilter::Include)?;
        let with_archived = content_search(&mut worker, &home, "quartz", &all, &cancellation)?;
        assert!(
            with_archived
                .matches
                .iter()
                .any(|(id, _)| id == "archived-text")
        );
        let archived_only = allowed_ids(&store, &flags, ArchiveFilter::Only)?;
        let archived_content =
            content_search(&mut worker, &home, "quartz", &archived_only, &cancellation)?;
        assert_eq!(archived_content.matches.len(), 1);
        assert_eq!(archived_content.matches[0].0, "archived-text");
        let restored = WorkspaceState::change(
            &home,
            "archived-text",
            WorkspaceAction::Unarchive,
        )?;
        let restored_allowed = allowed_ids(&store, &restored, ArchiveFilter::Hide)?;
        let reopened =
            content_search(&mut worker, &home, "quartz", &restored_allowed, &cancellation)?;
        assert!(reopened.matches.iter().any(|(id, _)| id == "archived-text"));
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
