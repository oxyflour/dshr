//! Persisted query responses compatible with dsh-session-query 0.2.2-rc.5 (Apache 2.0).

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::Arc;

use dshr_session_log::{SessionLog, SessionPersistence, SessionSnapshot, Tail};
use serde_json::{Value, json};

use crate::recovery::prepare_turn;
use crate::session::visible_surface;

pub(super) fn execute(store: &SessionPersistence, request: &Value) -> Option<Value> {
    let empty = Vec::new();
    let args = request.get("args").map_or(Some(&empty), Value::as_array);
    let operation = request["op"].as_str().unwrap_or_default();
    let arity = match operation {
        "listSessions" => 0,
        "filterEvents" => 2,
        "filterSessions" | "readSession" | "readTitle" | "readTitleSnapshot"
        | "readTitleSnapshots" | "listEvents" | "readSurface" | "traceSession" | "traceEvent"
        | "readEvent" | "searchSessions" | "searchEvents" => 1,
        _ => return Some(invalid_request()),
    };
    let Some(args) = args.filter(|args| args.len() == arity) else {
        return Some(invalid_request());
    };
    match operation {
        "listSessions" => list(store, &[]),
        "filterSessions" => match filters(&args[0])? {
            Ok(filters) => list(store, &filters),
            Err(error) => Some(failed(error)),
        },
        "readTitle" | "readTitleSnapshot" => {
            let id = args[0].as_str()?;
            let catalog = store.list().ok()?;
            let snapshot = title_observation(store, &catalog, id)?;
            Some(match snapshot {
                Ok(snapshot) if operation == "readTitle" => ok(snapshot["title"].clone()),
                Ok(snapshot) => ok(snapshot),
                Err(error) => failed(error),
            })
        }
        "readTitleSnapshots" => title_batch(store, args[0].as_array()?),
        "readSurface" => surface(store, args[0].as_str()?),
        "searchSessions" | "searchEvents" => Some(failed(query_error(
            "SESSION_QUERY_SEARCH_DISABLED",
            "session search is disabled: this deployment configures the session-query index with openAt \"never\"",
        ))),
        _ => None,
    }
}

fn ok(value: Value) -> Value {
    json!({"ok":true, "result":value})
}

fn failed(error: Value) -> Value {
    json!({"ok":false, "error":error})
}

fn invalid_request() -> Value {
    failed(
        json!({"name":"QueryRequestError", "code":"INVALID_QUERY_REQUEST",
        "message":"unknown query or incorrect argument count"}),
    )
}

fn query_error(code: &str, message: impl AsRef<str>) -> Value {
    json!({"name":"SessionQueryError", "code":code, "message":message.as_ref()})
}

fn not_found(id: &str) -> Value {
    query_error(
        "SESSION_QUERY_SESSION_NOT_FOUND",
        format!("session \"{id}\" not found"),
    )
}

enum Filter<'a> {
    Values {
        field: &'static str,
        values: &'a [Value],
    },
    CreatedAt {
        from: f64,
        to: f64,
    },
    Persisted(bool),
}

impl Filter<'_> {
    fn matches(&self, header: &Value) -> bool {
        match self {
            Self::Values { field, values } => values.contains(&header[*field]),
            Self::CreatedAt { from, to } => header["createdAt"]
                .as_f64()
                .is_some_and(|at| at >= *from && at <= *to),
            Self::Persisted(include) => *include,
        }
    }
}

fn filters(value: &Value) -> Option<Result<Vec<Filter<'_>>, Value>> {
    let invalid =
        |detail: String| query_error("SESSION_QUERY_INVALID_FILTER", format!("session {detail}"));
    let Some(items) = value.as_array() else {
        return Some(Err(invalid("filters must be an array".into())));
    };
    let mut filters = Vec::with_capacity(items.len());
    for item in items {
        if item.is_null() {
            return None;
        }
        let kind = item["kind"].as_str().unwrap_or_default();
        if kind == "created-at" {
            let bounds =
                |endpoint, default| item.get(endpoint).map_or(Some(default), Value::as_f64);
            let Some(from) = bounds("from", f64::NEG_INFINITY) else {
                return Some(Err(invalid("created-at filter from must be finite".into())));
            };
            let Some(to) = bounds("to", f64::INFINITY) else {
                return Some(Err(invalid("created-at filter to must be finite".into())));
            };
            if from > to {
                return Some(Err(invalid(
                    "created-at filter from must be less than or equal to to".into(),
                )));
            }
            filters.push(Filter::CreatedAt { from, to });
            continue;
        }
        let field = match kind {
            "id" => "id",
            "cwd" => "cwd",
            "parent" => "parentSession",
            "availability" => "persisted",
            _ => {
                let name = item["kind"]
                    .as_str()
                    .map_or_else(|| "(missing)".into(), |kind| format!("\"{kind}\""));
                return Some(Err(invalid(format!("unknown filter kind {name}"))));
            }
        };
        let nullable = matches!(kind, "cwd" | "parent");
        let Some(values) = item["values"].as_array().filter(|values| {
            values
                .iter()
                .all(|value| value.is_string() || nullable && value.is_null())
        }) else {
            let suffix = if nullable { " or null" } else { "" };
            return Some(Err(invalid(format!(
                "{kind} filter values must be an array of strings{suffix}"
            ))));
        };
        if kind == "availability" {
            if let Some(unknown) = values
                .iter()
                .find(|value| **value != "live" && **value != "persisted")
            {
                let unknown = unknown.as_str().expect("validated filter string");
                return Some(Err(invalid(format!(
                    "availability filter contains unknown value \"{unknown}\""
                ))));
            }
            filters.push(Filter::Persisted(
                values.iter().any(|value| value == "persisted"),
            ));
        } else {
            filters.push(Filter::Values { field, values });
        }
    }
    Some(Ok(filters))
}

fn list(store: &SessionPersistence, filters: &[Filter<'_>]) -> Option<Value> {
    let mut catalog = store.list().ok()?;
    catalog.retain(|entry| filters.iter().all(|filter| filter.matches(&entry.header)));
    let created = |entry: &SessionSnapshot| entry.header["createdAt"].as_u64().unwrap_or_default();
    catalog.sort_unstable_by_key(|entry| Reverse(created(entry)));
    // Intl locale ordering for equal timestamps belongs to the original runtime.
    if catalog
        .windows(2)
        .any(|pair| created(&pair[0]) == created(&pair[1]))
    {
        return None;
    }
    let mut records = Vec::with_capacity(catalog.len());
    for entry in catalog {
        let artifact = entry.artifact?;
        records.push(
            json!({"header":entry.header, "live":false, "persisted":true,
            "formatStatus":artifact.format_status}),
        );
    }
    Some(ok(Value::Array(records)))
}

fn title_batch(store: &SessionPersistence, ids: &[Value]) -> Option<Value> {
    let mut seen = HashSet::new();
    let ids: Vec<&str> = ids.iter().map(Value::as_str).collect::<Option<_>>()?;
    let mut records = Vec::new();
    if ids.is_empty() {
        return Some(ok(Value::Array(records)));
    }
    let catalog = store.list().ok()?;
    for id in ids.into_iter().filter(|id| seen.insert(*id)) {
        records.push(match title_observation(store, &catalog, id)? {
            Ok(value) => json!({"sessionId":id, "status":"fulfilled", "value":value}),
            Err(reason) => json!({"sessionId":id, "status":"rejected", "reason":reason}),
        });
    }
    Some(ok(Value::Array(records)))
}

fn title_observation(
    store: &SessionPersistence,
    catalog: &[SessionSnapshot],
    id: &str,
) -> Option<Result<Value, Value>> {
    let Some(listed) = catalog.iter().find(|entry| entry.header["id"] == id) else {
        return Some(Err(not_found(id)));
    };
    let log = current(store, listed, id)?;
    let mut observation = json!({"session":listed.header});
    if let Some(event) = log
        .events()
        .iter()
        .rev()
        .find(|event| event["type"] == "session/title")
    {
        let data = &event["data"];
        let source = &data["source"];
        let kind = source["kind"].as_str()?;
        let source = match kind {
            "user" | "fallback" => json!({"kind":kind}),
            "provider" => {
                let mut source_copy = json!({"kind":kind, "provider":source["provider"].as_str()?});
                if let Some(model) = source.get("model") {
                    source_copy["model"] = Value::Object(model.as_object()?.clone());
                }
                source_copy
            }
            _ => return None,
        };
        observation["title"] = json!({"title":data["title"].as_str()?, "messageSeqs":data["messageSeqs"].as_array()?,
            "source":source, "eventSeq":event["seq"], "updatedAt":event["time"]});
    }
    Some(Ok(observation))
}

fn surface(store: &SessionPersistence, id: &str) -> Option<Value> {
    let catalog = store.list().ok()?;
    let Some(listed) = catalog.iter().find(|entry| entry.header["id"] == id) else {
        return Some(failed(not_found(id)));
    };
    let log = current(store, listed, id)?;
    let events = log.events();
    Some(ok(
        json!({"session":listed.header, "inheritedEventCount":log.inherited_event_count().ok()?,
        "capturedThroughSeq":events.last().map(|event| &event["seq"]),
        "events":visible_surface(events).ok()?}),
    ))
}

fn current(
    store: &SessionPersistence,
    listed: &SessionSnapshot,
    id: &str,
) -> Option<Arc<SessionLog>> {
    if listed.artifact.as_ref()?.format_status != "current" {
        return None;
    }
    let log = store.read(id, None).ok()?;
    let header = listed.header.as_object()?;
    let loaded = log.header().as_object()?;
    if log.tail() != Tail::Complete
        || loaded.len() != header.len() + 1
        || header
            .iter()
            .any(|(key, value)| loaded.get(key) != Some(value))
        || !prepare_turn(log.events()).ok()?.1.is_empty()
    {
        return None;
    }
    Some(log)
}
