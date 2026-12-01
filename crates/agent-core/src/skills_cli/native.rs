//! Windows file skills compatible with DSH 0.2.2-rc.5.
//! Model-facing wording follows dsh-skill and dsh-tool-skill under the Apache 2.0 license.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use dshr_agent_core::{Session, ToolCall, ToolReply, new_id};
use dshr_plugin_host::profile::parse_yaml_document;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{SkillAccess, invalid};

#[derive(Default)]
pub(super) struct Catalog(BTreeMap<String, Candidate>);

struct Candidate {
    path: PathBuf,
    resource_base: PathBuf,
    description: String,
    model_invocable: bool,
}

struct Document<'a> {
    name: String,
    description: String,
    model_invocable: bool,
    user_invocable: bool,
    body: &'a str,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct CatalogEntry {
    name: String,
    description: String,
}

impl Catalog {
    pub(super) fn discover(access: &SkillAccess<'_>) -> io::Result<Self> {
        let mut roots: Vec<_> = access.roots.iter().collect();
        roots.sort_by_key(|root| root.precedence);
        let mut winners = BTreeMap::new();
        for root in roots {
            let mut names = HashSet::new();
            for entry in root.entries(access.cancel)? {
                if root.skip_system && entry.name == ".system" {
                    continue;
                }
                let (file, resource_base) = if entry.directory {
                    (entry.path.join("SKILL.md"), entry.path)
                } else {
                    (entry.path, root.path.clone())
                };
                let Some(raw) = read(access, &file)? else {
                    continue;
                };
                let Some(doc) = parse(&file, &raw)? else {
                    continue;
                };
                if !names.insert(doc.name.clone()) {
                    return Err(invalid(
                        "same-directory skill ties require the original locale ordering",
                    ));
                }
                winners.entry(doc.name).or_insert(Candidate {
                    path: file,
                    resource_base,
                    description: doc.description,
                    model_invocable: doc.model_invocable,
                });
            }
        }
        access.cancel.check()?;
        Ok(Self(winners))
    }

    pub(super) fn compose(
        &self,
        session: &Session,
        claimed: &[&Value],
        limit: usize,
        access: &SkillAccess<'_>,
    ) -> io::Result<Vec<Value>> {
        let mut injections = Vec::new();
        let entries = self
            .0
            .iter()
            .filter(|(_, candidate)| candidate.model_invocable)
            .map(|(name, candidate)| {
                Ok(CatalogEntry {
                    name: name.clone(),
                    description: catalog_description(&candidate.description, limit)?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;

        let prior = session
            .events()
            .iter()
            .any(|event| catalog_source(event).is_some());
        let visible = if prior {
            session
                .visible_events()?
                .into_iter()
                .filter_map(|event| {
                    let (entries, incomplete) = catalog_source(event)?;
                    Some((event["seq"].as_u64()?, entries, incomplete))
                })
                .max_by_key(|(seq, _, _)| *seq)
        } else {
            None
        };
        if (prior || !entries.is_empty())
            && !visible.is_some_and(|(_, previous, incomplete)| !incomplete && previous == entries)
        {
            let mut source = json!({"kind":"skill-catalog","form":"catalog","entries":entries});
            if prior {
                source["update"] = json!(true);
            }
            injections.push(message(source, render_catalog(&entries, prior))?);
        }

        let mut seen = HashSet::new();
        for text in claimed
            .iter()
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter_map(|block| {
                (block["type"] == "text")
                    .then(|| block["text"].as_str())
                    .flatten()
            })
        {
            for name in text
                .split(js_space)
                .filter_map(|token| token.strip_prefix('/'))
                .filter(|name| valid_name(name))
            {
                if !seen.insert(name) {
                    continue;
                }
                if let Some(candidate) = self.0.get(name)
                    && let Some(rendered) = candidate.load_for_user(name, access)?
                {
                    injections.push(message(
                        json!({"kind":"skill-invocation", "name":name, "form":"instructions"}),
                        rendered,
                    )?);
                }
            }
        }
        access.cancel.check()?;
        Ok(injections)
    }

    pub(super) fn execute(
        &self,
        call: &ToolCall,
        access: &SkillAccess<'_>,
    ) -> io::Result<ToolReply> {
        let args: Value = if call.arguments.is_empty() {
            json!({})
        } else {
            serde_json::from_str(&call.arguments).unwrap_or(Value::Null)
        };
        let argument_error = |violation| {
            ToolReply::failure(
                format!("Error: invalid arguments: {violation}"),
                "ToolArgsError",
                "INVALID_ARGS",
            )
        };
        if !args.is_object() {
            return Ok(argument_error("\"arguments\" must be an object"));
        }
        if args.get("name").is_none() {
            return Ok(argument_error("missing required property \"name\""));
        }
        let Some(name) = args["name"].as_str() else {
            return Ok(argument_error("\"name\" must be a string"));
        };
        let failure = |message| {
            Ok(ToolReply::failure(
                format!("Error: {message}"),
                "ToolExecutionError",
                "TOOL_EXECUTION_FAILED",
            ))
        };
        if !valid_name(name) {
            return failure(format!("invalid skill name \"{name}\""));
        }
        let unknown = || {
            failure(format!(
                "skill \"{name}\" is unknown or no longer available"
            ))
        };
        let Some(candidate) = self.0.get(name) else {
            return unknown();
        };
        if !candidate.model_invocable {
            return failure(format!(
                "skill \"{name}\" is not available for model invocation"
            ));
        }
        let Some(raw) = read(access, &candidate.path)? else {
            return unknown();
        };
        let Some(doc) = parse(&candidate.path, &raw)?.filter(|doc| doc.name == name) else {
            return unknown();
        };
        if !doc.model_invocable {
            return failure(format!(
                "skill \"{name}\" is not available for model invocation"
            ));
        }
        Ok(ToolReply::text(candidate.render(&doc)?, None))
    }
}

impl Candidate {
    fn load_for_user(&self, name: &str, access: &SkillAccess<'_>) -> io::Result<Option<String>> {
        let Some(raw) = read(access, &self.path)? else {
            return Ok(None);
        };
        let Some(doc) = parse(&self.path, &raw)?.filter(|doc| doc.name == name) else {
            return Ok(None);
        };
        if doc.user_invocable {
            self.render(&doc).map(Some)
        } else {
            Ok(None)
        }
    }

    fn render(&self, doc: &Document<'_>) -> io::Result<String> {
        let base = self
            .resource_base
            .to_str()
            .ok_or_else(|| invalid("skill resource base must be Unicode"))?;
        Ok(format!(
            concat!(
                "<skill_content name=\"{}\">\n<skill_resources>\nBase directory for this skill: {}\n",
                "Resolve relative paths mentioned by this skill against the base directory before using them. Load referenced resources only as needed.\n",
                "</skill_resources>\n\n<skill_instructions>\n{}\n</skill_instructions>\n</skill_content>"
            ),
            doc.name,
            escape(base),
            doc.body
        ))
    }
}

fn read(access: &SkillAccess<'_>, path: &Path) -> io::Result<Option<String>> {
    access.cancel.check()?;
    let Some((_, mut file)) = access.open(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        access.cancel.check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    // Locked Node provider skips a file when its UTF-8 decoder rejects it.
    Ok(String::from_utf8(bytes).ok())
}

fn frontmatter(raw: &str) -> Option<(&str, &str)> {
    let (opening, contents) = raw.split_once('\n')?;
    if opening.strip_suffix('\r').unwrap_or(opening) != "---" {
        return None;
    }
    let mut offset = 0;
    for line in contents.split_inclusive('\n') {
        let end = line.strip_suffix('\n').unwrap_or(line);
        if end.strip_suffix('\r').unwrap_or(end) == "---" {
            return Some((&contents[..offset], &contents[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

fn parse<'a>(path: &Path, raw: &'a str) -> io::Result<Option<Document<'a>>> {
    let Some((yaml, body)) = frontmatter(raw) else {
        return Ok(None);
    };
    if yaml.trim().is_empty() {
        return Ok(None);
    }
    let data = parse_yaml_document(path, yaml)?;
    let Some(name) = data["name"].as_str().filter(|name| valid_name(name)) else {
        return Ok(None);
    };
    let Some(description) = data["description"].as_str().filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if ["disableModelInvocation", "modelInvocable", "userInvocable"]
        .iter()
        .any(|key| data.get(key).is_some())
    {
        return Ok(None);
    }
    let Some(disable_model) = invocation_flag(data.get("disable-model-invocation"), false) else {
        return Ok(None);
    };
    let Some(user_invocable) = invocation_flag(data.get("user-invocable"), true) else {
        return Ok(None);
    };
    Ok(Some(Document {
        name: name.to_owned(),
        description: description.to_owned(),
        model_invocable: !disable_model,
        user_invocable,
        body: body.trim_matches(js_space),
    }))
}

fn invocation_flag(value: Option<&Value>, default: bool) -> Option<bool> {
    match value {
        None => Some(default),
        Some(Value::Bool(value)) => Some(*value),
        Some(Value::Number(value)) => match value.as_f64()? {
            0.0 => Some(false),
            1.0 => Some(true),
            _ => None,
        },
        Some(Value::String(value)) => match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn valid_name(name: &str) -> bool {
    name.split('-').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

fn js_space(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn catalog_description(text: &str, limit: usize) -> io::Result<String> {
    let words = text
        .split(js_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let normalized = words.join(" ");
    if normalized.encode_utf16().count() <= limit {
        return Ok(normalized);
    }
    let prefix = normalized
        .encode_utf16()
        .take(limit - 3)
        .collect::<Vec<_>>();
    let mut prefix = String::from_utf16(&prefix)
        .map_err(|_| invalid("skill description limit splits a UTF-16 character"))?;
    prefix.push_str("...");
    Ok(prefix)
}

fn catalog_source(event: &Value) -> Option<(Vec<CatalogEntry>, bool)> {
    let source = &event["data"]["source"];
    if event["type"] != "user/message" || source["kind"] != "skill-catalog" {
        return None;
    }
    let entries: Vec<CatalogEntry> = serde_json::from_value(source["entries"].clone()).ok()?;
    entries
        .iter()
        .all(|entry| !entry.name.is_empty())
        .then_some((entries, source["incomplete"] == true))
}

fn message(source: Value, text: String) -> io::Result<Value> {
    Ok(
        json!({"id":new_id()?,"role":"user","source":source,"content":[{"type":"text","text":text}]}),
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn render_catalog(entries: &[CatalogEntry], update: bool) -> String {
    let mut lines = vec!["<system-reminder>".to_owned()];
    let (heading, instruction, gesture) = if !update {
        (
            "A skill is a reusable set of task-specific instructions. The following skills are available in this session:",
            "If the user names a skill, or the task clearly matches a skill's description, call the `skill` tool with the exact skill name before taking task actions. Load all applicable skills, then follow their full instructions. This catalog contains summaries only; do not infer or follow a skill's instructions until it has been loaded.",
            "A user may also invoke a skill directly; its <skill_content> block then appears in this conversation. Follow it, and do not call the `skill` tool again for that skill.",
        )
    } else if entries.is_empty() {
        (
            "The available skill catalog changed. This complete catalog replaces every earlier available-skills list in this session:",
            "No skills are currently available through the `skill` tool. Do not use names from earlier skill catalogs.",
            "A user may still invoke a skill directly; its <skill_content> block then appears in this conversation. Follow it, and do not call the `skill` tool for it.",
        )
    } else {
        (
            "The available skill catalog changed. This complete catalog replaces every earlier available-skills list in this session:",
            "Use only names in this replacement catalog. If the user names a listed skill, or the task clearly matches its description, call the `skill` tool with the exact name before acting.",
            "A user may also invoke a skill directly; its <skill_content> block then appears in this conversation. Follow it, and do not call the `skill` tool again for that skill.",
        )
    };
    lines.extend([heading, "", "<available_skills>"].map(str::to_owned));
    lines.extend(
        entries
            .iter()
            .map(|entry| format!("- `{}`: {}", entry.name, escape(&entry.description))),
    );
    lines.extend(
        [
            "</available_skills>",
            "",
            instruction,
            gesture,
            "</system-reminder>",
        ]
        .map(str::to_owned),
    );
    lines.join("\n")
}
