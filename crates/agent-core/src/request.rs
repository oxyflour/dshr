use std::collections::HashSet;
use std::io;

use serde_json::{Value, json};

use crate::{Model, ToolDefinition, ToolUpdate, new_id};

pub(crate) struct RequestAdmission {
    header: Value,
    context: Value,
    previous_header: Option<usize>,
    previous_context: Option<usize>,
    pub(crate) starts_series: bool,
    pub(crate) system_prompt_in_history: bool,
}

impl RequestAdmission {
    pub(crate) fn changes_route(&self, events: &[Value]) -> bool {
        self.previous_header.is_some_and(|position| {
            let previous = &events[position]["data"]["header"]["config"];
            let current = &self.header["config"];
            previous["provider"] != current["provider"] || previous["model"] != current["model"]
        })
    }

    pub(crate) fn new(
        model: &dyn Model,
        tools: &[&ToolDefinition],
        events: &[Value],
    ) -> Option<Self> {
        let metadata = model.request_metadata()?;
        let mut config = json!({"provider":model.provider(),"model":model.name()});
        let mut defaults = json!({});
        if let Some(effort) = metadata.reasoning_effort {
            config["reasoningEffort"] = json!(effort);
            if metadata.uses_default_effort {
                defaults["reasoningEffort"] = json!(true);
            }
        }
        if let Some(max_tokens) = metadata.max_tokens {
            config["maxTokens"] = json!(max_tokens);
            defaults["maxTokens"] = json!(true);
        }
        let mut header = json!({"config": config});
        if metadata.max_tokens.is_some() || defaults.get("reasoningEffort").is_some() {
            header["adapterDefaults"] = defaults;
        }
        if !tools.is_empty() {
            header["tools"] = tools.iter().map(|tool| {
                json!({"name":tool.name,"description":tool.description,"parameters":tool.input_schema})
            }).collect();
        }
        let mut context = json!({"provider":model.provider(),"model":model.name(),
            "contextWindow":metadata.context_window});
        if metadata.system_prompt_in_history {
            context["systemPromptUpdate"] = json!("in-history");
        }
        let mut previous_header = None;
        let mut previous_context = None;
        for (position, event) in events.iter().enumerate().rev() {
            match event["type"].as_str() {
                Some("request/header") if previous_header.is_none() => {
                    previous_header = Some(position);
                }
                Some("request/context") if previous_context.is_none() => {
                    previous_context = Some(position);
                }
                _ => (),
            }
            if previous_header.is_some() && previous_context.is_some() {
                break;
            }
        }
        let starts_series = previous_header.is_some_and(|position| {
            let previous = &events[position]["data"]["header"];
            previous["config"]["provider"] != header["config"]["provider"]
                || previous["config"]["model"] != header["config"]["model"]
                || tools_start_series(previous, &header, metadata.tool_update)
        });
        Some(Self {
            header,
            context,
            previous_header,
            previous_context,
            starts_series,
            system_prompt_in_history: metadata.system_prompt_in_history,
        })
    }

    pub(crate) fn append(
        self,
        events: &[Value],
        drafts: &mut Vec<Value>,
        turn: u64,
        step: u64,
    ) -> io::Result<()> {
        let previous_header = self
            .previous_header
            .map(|position| &events[position]["data"]["header"]);
        let previous_context = self
            .previous_context
            .map(|position| &events[position]["data"]);
        if let Some(notice) = previous_header
            .map(|prior| switch_notice(&prior["config"], &self.header["config"]))
            .transpose()?
            .flatten()
        {
            drafts.push(notice);
        }
        let header_seq = events.len() + drafts.len();
        let content = previous_header
            .filter(|previous| previous["tools"] != self.header["tools"])
            .map(|previous| tool_changes(previous, &self.header));
        let mut header = json!({
            "header":self.header,"reason":if previous_header.is_some() {"resume"} else {"initial"},
        });
        if self.starts_series {
            header["startsSeries"] = json!(true);
        }
        drafts.push(json!({"type":"request/header", "data":header}));
        if let Some((content, has_additions)) = content.filter(|(content, _)| !content.is_empty()) {
            let mut data = json!({"turn":turn,"step":step,"message":{
                "id":new_id()?, "role":"developer","source":{"kind":"tool-registry"},"content":content,
            }});
            if has_additions {
                data["headerSeq"] = json!(header_seq);
            }
            drafts.push(json!({"type":"developer/message","surfaceOp":"append","data":data}));
        }
        if previous_context != Some(&self.context) {
            drafts.push(json!({"type":"request/context","data":self.context}));
        }
        Ok(())
    }
}

fn tools_of(header: &Value) -> impl Iterator<Item = &str> + Clone {
    header["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str())
}

fn tools_start_series(before: &Value, after: &Value, capability: ToolUpdate) -> bool {
    if before["tools"] == after["tools"] {
        return false;
    }
    if capability == ToolUpdate::LeadingOnly {
        return true;
    }
    let previous: HashSet<_> = tools_of(before).collect();
    let current: HashSet<_> = tools_of(after).collect();
    if capability == ToolUpdate::AdditionOnly
        && (previous.is_empty() || !previous.is_subset(&current))
    {
        return true;
    }
    let retained_before = before["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| current.contains(name))
        });
    let retained_after = after["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| previous.contains(name))
        });
    !retained_before.eq(retained_after)
}

fn tool_changes(before: &Value, after: &Value) -> (Vec<Value>, bool) {
    let previous = tools_of(before);
    let current = tools_of(after);
    let previous_names: HashSet<_> = previous.clone().collect();
    let current_names: HashSet<_> = current.clone().collect();
    let mut changes: Vec<_> = current
        .filter(|name| !previous_names.contains(name))
        .map(|name| json!({"type":"tool-addition","toolName":name}))
        .collect();
    let has_additions = !changes.is_empty();
    changes.extend(
        previous
            .filter(|name| !current_names.contains(name))
            .map(|name| json!({"type":"tool-removal","toolName":name})),
    );
    (changes, has_additions)
}

fn switch_notice(before: &Value, after: &Value) -> io::Result<Option<Value>> {
    let Some(previous) = before["model"].as_str() else {
        return Ok(None);
    };
    let Some(current) = after["model"].as_str() else {
        return Ok(None);
    };
    if before["provider"] == after["provider"] && previous == current {
        return Ok(None);
    }
    let (from, to) = if before["provider"] == after["provider"] {
        (previous.to_owned(), current.to_owned())
    } else {
        (
            format!(
                "{}/{previous}",
                before["provider"].as_str().unwrap_or_default()
            ),
            format!(
                "{}/{current}",
                after["provider"].as_str().unwrap_or_default()
            ),
        )
    };
    let mut summary = format!("{from} → {to}");
    if summary.encode_utf16().count() > 120 {
        let mut units = 0;
        let end = summary
            .char_indices()
            .find_map(|(index, char)| {
                units += char.len_utf16();
                (units > 119).then_some(index)
            })
            .expect("summary exceeds the limit");
        summary.truncate(end);
        summary.push('…');
    }
    let text = format!(
        "[model changed: assistant turns above this point were generated by {from}; the session continues with {to}]"
    );
    Ok(Some(
        json!({"type":"user/message","surfaceOp":"append","data":{
            "id":new_id()?, "role":"user",
            "source":{"kind":"model-selection","form":"notice","summary":summary},
            "content":[{"type":"text","text":text}],
        }}),
    ))
}
