use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::{ToolDefinition, ToolUpdate};

#[derive(Clone, Copy, Serialize)]
pub(super) struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a Value,
    #[serde(skip_serializing_if = "is_false")]
    defer_loading: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl<'a> WireTool<'a> {
    pub(super) fn logged(value: &'a Value) -> Option<Self> {
        let input_schema = value.get("parameters").filter(|value| value.is_object())?;
        Some(Self {
            name: value["name"].as_str()?,
            description: value["description"].as_str()?,
            input_schema,
            defer_loading: value["deferLoading"] == true,
        })
    }

    pub(super) fn current(tool: &'a ToolDefinition) -> Self {
        Self {
            name: tool.name.as_ref(),
            description: &tool.description,
            input_schema: &tool.input_schema,
            defer_loading: false,
        }
    }
}

pub(super) struct Projection<'a> {
    pub(super) declarations: Vec<WireTool<'a>>,
    emitted: HashSet<(u64, usize)>,
}

impl<'a> Projection<'a> {
    pub(super) fn resolve(
        capability: ToolUpdate,
        log: &'a [Value],
        surface: &[&'a Value],
        current: Vec<WireTool<'a>>,
    ) -> Self {
        if capability != ToolUpdate::LeadingOnly
            && surface.iter().rev().any(|event| {
                event["type"] == "developer/message" && changes(event).next().is_some()
            })
            && let Some(history) = restore(log, surface, &current)
        {
            let projection = history.project(capability);
            // The Messages endpoint requires an immediate tool when any
            // declarations are deferred.
            if projection.declarations.is_empty()
                || projection
                    .declarations
                    .iter()
                    .any(|tool| !tool.defer_loading)
            {
                return projection;
            }
        }
        Self {
            declarations: current,
            emitted: HashSet::new(),
        }
    }

    pub(super) fn includes(&self, seq: Option<u64>, index: usize) -> bool {
        seq.is_some_and(|seq| self.emitted.contains(&(seq, index)))
    }
}

fn schemas(header: &Value) -> &[Value] {
    header["data"]["header"]["tools"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

fn changes(event: &Value) -> impl Iterator<Item = (usize, bool, &Value)> {
    event["data"]["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, block)| match block["type"].as_str() {
            Some("tool-addition") => Some((index, true, &block["toolName"])),
            Some("tool-removal") => Some((index, false, &block["toolName"])),
            _ => None,
        })
}

enum Change<'a> {
    Add(WireTool<'a>),
    Remove(&'a str),
}

struct Update<'a> {
    seq: u64,
    changes: Vec<(usize, Change<'a>)>,
}

struct History<'a> {
    baseline: Vec<WireTool<'a>>,
    updates: Vec<Update<'a>>,
}

fn restore<'a>(
    log: &'a [Value],
    surface: &[&'a Value],
    current: &[WireTool<'a>],
) -> Option<History<'a>> {
    let mut baseline = None;
    let mut updates = Vec::new();
    let mut declared = HashMap::<&str, &Value>::new();
    let mut active = &[][..];
    let mut available = HashSet::new();
    for event in log {
        let kind = event["type"].as_str();
        if kind == Some("request/header") {
            active = schemas(event);
            let redeclared = active.iter().any(|tool| {
                tool["name"]
                    .as_str()
                    .and_then(|name| declared.get(name))
                    .is_some_and(|before| *before != tool)
            });
            if baseline.is_none()
                || event["data"]["startsSeries"] == true
                || event["data"]["reason"] == "series"
                || redeclared
            {
                declared.clear();
                available.clear();
                let mut declarations = Vec::with_capacity(active.len());
                for source in active {
                    let tool = WireTool::logged(source)?;
                    if !available.insert(tool.name) {
                        return None;
                    }
                    declared.insert(tool.name, source);
                    declarations.push(tool);
                }
                baseline = Some(declarations);
                updates.clear();
            }
            continue;
        }
        if kind != Some("developer/message") {
            continue;
        }
        let mut update = Vec::new();
        for (position, addition, name) in changes(event) {
            let name = name.as_str()?;
            let action = if addition {
                let reference = usize::try_from(event["data"]["headerSeq"].as_u64()?).ok()?;
                let source_header = log
                    .get(reference)
                    .filter(|header| header["type"] == "request/header")?;
                let source = schemas(source_header)
                    .iter()
                    .find(|tool| tool["name"] == name)?;
                available.insert(name);
                declared.insert(name, source);
                Change::Add(WireTool::logged(source)?)
            } else {
                available.remove(name);
                Change::Remove(name)
            };
            update.push((position, action));
        }
        if !update.is_empty() {
            updates.push(Update {
                seq: event["seq"].as_u64()?,
                changes: update,
            });
        }
    }

    // A legacy or truncated history can omit a header or an activation.
    // Use the live registry if the full delta sequence cannot be replayed.
    if current.len() != active.len() || active.len() != available.len() {
        return None;
    }
    let registry: HashMap<_, _> = current.iter().map(|tool| (tool.name, *tool)).collect();
    for source in active {
        let historical = WireTool::logged(source)?;
        let live = registry.get(historical.name)?;
        if !available.contains(historical.name)
            || live.description != historical.description
            || live.input_schema != historical.input_schema
        {
            return None;
        }
    }
    let visible: HashSet<_> = surface
        .iter()
        .filter(|event| event["type"] == "developer/message")
        .filter_map(|event| event["seq"].as_u64())
        .collect();
    if updates.iter().any(|update| !visible.contains(&update.seq)) {
        return None;
    }
    Some(History {
        baseline: baseline?,
        updates,
    })
}

impl<'a> History<'a> {
    fn project(self, capability: ToolUpdate) -> Projection<'a> {
        let (mut declarations, retained_from) = if capability == ToolUpdate::AdditionOnly {
            self.addition_only_baseline()
        } else {
            (self.baseline, 0)
        };
        let mut declared: HashSet<_> = declarations.iter().map(|tool| tool.name).collect();
        let mut offered: HashSet<_> = declarations
            .iter()
            .filter(|tool| !tool.defer_loading)
            .map(|tool| tool.name)
            .collect();
        let mut emitted = HashSet::new();
        for update in &self.updates[retained_from..] {
            for (position, action) in &update.changes {
                let active = match *action {
                    Change::Add(tool) => {
                        if declared.insert(tool.name) {
                            declarations.push(WireTool {
                                defer_loading: true,
                                ..tool
                            });
                        }
                        offered.insert(tool.name)
                    }
                    Change::Remove(name) => {
                        capability == ToolUpdate::InHistory && offered.remove(name)
                    }
                };
                if active {
                    emitted.insert((update.seq, *position));
                }
            }
        }
        Projection {
            declarations,
            emitted,
        }
    }

    fn addition_only_baseline(&self) -> (Vec<WireTool<'a>>, usize) {
        let mut available = self.baseline.clone();
        let mut baseline = self.baseline.clone();
        let mut retained_from = 0;
        for (index, update) in self.updates.iter().enumerate() {
            let mut reset = available.is_empty()
                && update
                    .changes
                    .iter()
                    .any(|(_, action)| matches!(action, Change::Add(_)));
            for (_, action) in &update.changes {
                match *action {
                    Change::Add(tool) => {
                        let immediate = WireTool {
                            defer_loading: false,
                            ..tool
                        };
                        if let Some(existing) = available
                            .iter_mut()
                            .find(|existing| existing.name == tool.name)
                        {
                            *existing = immediate;
                        } else {
                            available.push(immediate);
                        }
                    }
                    Change::Remove(name) => {
                        reset = true;
                        available.retain(|tool| tool.name != name);
                    }
                }
            }
            if reset {
                baseline.clone_from(&available);
                retained_from = index + 1;
            }
        }
        (baseline, retained_from)
    }
}
