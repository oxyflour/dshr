use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

use dshr_agent_core::ToolReply;
use serde::Serialize;
use serde_json::{Value, json};

use super::spill::{RETRIEVAL_HINT, SpillRef};
use super::{Failure, Settings};

pub(super) fn glob(
    stdout: &str,
    root: &Path,
    settings: &Settings,
    save: Option<impl FnOnce(&str) -> Option<SpillRef>>,
) -> ToolReply {
    let mut paths: Vec<_> = stdout.lines().filter(|path| !path.is_empty()).collect();
    let total = paths.len();
    let truncated = total > settings.glob_max_results;
    let mut spill = None;
    let mut basis = String::from(".");
    if truncated {
        spill = save.and_then(|save| save(&paths.join("\n")));
        if settings.sample_over_cap_glob_results {
            let sample = sample_paths(&paths, root, settings.glob_max_results);
            paths = sample.paths;
            if sample.groups != total {
                basis = format!(
                    ", sampled across {} of the {} top-level entries this pattern matched instead of taken in modification-time order.",
                    sample.shown, sample.groups,
                );
                if sample.shown < sample.groups {
                    basis.push_str(" Narrow path to inspect a specific subtree.");
                }
            }
        } else {
            paths.truncate(settings.glob_max_results);
        }
    }
    let mut text = if paths.is_empty() {
        "No files found".to_owned()
    } else {
        paths.join("\n")
    };
    if truncated {
        let recovery = match spill {
            Some(spill) => format!(
                "Full sorted result stored at: {}. {RETRIEVAL_HINT}",
                spill.locator
            ),
            None => "The complete result could not be saved; narrow pattern or path to see more."
                .to_owned(),
        };
        let _ = write!(
            text,
            "\n\n(Showing {} of {total} paths{basis} {recovery})",
            paths.len()
        );
    }
    let meta = metadata(
        "paths",
        "paths",
        paths.into_iter().map(Value::from).collect(),
        total,
        truncated,
        settings.search_meta_max_bytes,
    );
    ToolReply::text(text, Some(meta))
}

struct GlobSample<'a> {
    paths: Vec<&'a str>,
    shown: usize,
    groups: usize,
}

fn sample_paths<'a>(paths: &[&'a str], root: &Path, max: usize) -> GlobSample<'a> {
    let mut by_name = HashMap::new();
    let mut groups: Vec<Vec<&str>> = Vec::new();
    for path in paths {
        let relative = Path::new(path)
            .strip_prefix(root)
            .unwrap_or_else(|_| Path::new(path));
        let name = relative.iter().next();
        let index = *by_name.entry(name).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push(path);
    }
    let mut remaining = max;
    let mut kept = vec![0; groups.len()];
    let mut active: Vec<usize> = (0..groups.len()).collect();
    while remaining > 0 && !active.is_empty() {
        for &group in active.iter().take(remaining) {
            kept[group] += 1;
        }
        remaining = remaining.saturating_sub(active.len());
        active.retain(|&group| kept[group] < groups[group].len());
    }
    let shown = kept.iter().filter(|&&count| count > 0).count();
    let group_count = groups.len();
    let paths = groups
        .into_iter()
        .zip(kept)
        .flat_map(|(paths, keep)| paths.into_iter().take(keep))
        .collect();
    GlobSample {
        paths,
        shown,
        groups: group_count,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Match {
    line_number: u64,
    line: String,
}

#[derive(Serialize)]
struct FileMatches {
    path: String,
    matches: Vec<Match>,
}

pub(super) fn grep(
    stdout: &str,
    settings: &Settings,
    save: Option<impl FnOnce(&str) -> Option<SpillRef>>,
) -> Result<ToolReply, Failure> {
    let mut total = 0;
    let mut files: Vec<FileMatches> = Vec::new();
    let mut by_name = HashMap::new();
    let mut overflow = Vec::new();
    for line in stdout.lines().filter(|line| !line.is_empty()) {
        let record: Value =
            serde_json::from_str(line).map_err(|_| malformed("a line is not JSON"))?;
        if !record.is_object() {
            return Err(malformed("a record is not an object"));
        }
        if record["type"] != "match" {
            continue;
        }
        let data = &record["data"];
        let path = data["path"]["text"]
            .as_str()
            .ok_or_else(|| malformed("a match record has no path text"))?;
        let line_number = data["line_number"]
            .as_u64()
            .ok_or_else(|| malformed("a match record has no line number"))?;
        let content = match (
            data["lines"]["text"].as_str(),
            data["lines"]["bytes"].is_string(),
        ) {
            (Some(content), _) => content
                .strip_suffix("\r\n")
                .or_else(|| content.strip_suffix('\n'))
                .unwrap_or(content),
            (None, true) => "(line is not valid UTF-8)",
            (None, false) => {
                return Err(malformed("a match record has neither line text nor bytes"));
            }
        };
        total += 1;
        let inline = total <= settings.grep_max_matches;
        if !inline && save.is_none() {
            continue;
        }
        let index = *by_name.entry(path.to_owned()).or_insert_with(|| {
            files.push(FileMatches {
                path: path.to_owned(),
                matches: Vec::new(),
            });
            files.len() - 1
        });
        let line = if content.len() > settings.grep_max_line_bytes {
            let end = content.floor_char_boundary(settings.grep_max_line_bytes);
            format!("{} (line truncated)", &content[..end])
        } else {
            content.to_owned()
        };
        let entry = Match { line_number, line };
        if inline {
            files[index].matches.push(entry);
        } else {
            overflow.push((index, entry));
        }
    }
    let kept = total.min(settings.grep_max_matches);
    let truncated = kept < total;
    let mut text = match (total, truncated) {
        (0, _) => "No matches found".to_owned(),
        (1, _) => "Found 1 match".to_owned(),
        (_, true) => format!("Found {kept} of {total} matches"),
        (_, false) => format!("Found {total} matches"),
    };
    append_matches(&mut text, &files);
    let groups = files
        .iter()
        .filter(|file| !file.matches.is_empty())
        .map(|file| json!(file))
        .collect();
    let meta = metadata(
        "matches",
        "files",
        groups,
        total,
        truncated,
        settings.search_meta_max_bytes,
    );
    if truncated {
        let spill = save.and_then(|save| {
            for (index, entry) in overflow {
                files[index].matches.push(entry);
            }
            let mut complete = format!("Found {total} matches");
            append_matches(&mut complete, &files);
            save(&complete)
        });
        let recovery = match spill {
            Some(spill) => format!("Full grep result stored at: {}. {RETRIEVAL_HINT}", spill.locator),
            None => "The complete result could not be saved; narrow pattern, path, or include to see more.".to_owned(),
        };
        let _ = write!(text, "\n\n({recovery})");
    }
    Ok(ToolReply::text(text, Some(meta)))
}

fn append_matches(text: &mut String, files: &[FileMatches]) {
    for file in files.iter().filter(|file| !file.matches.is_empty()) {
        let _ = write!(text, "\n\n{}", file.path);
        for entry in &file.matches {
            let _ = write!(text, "\nLine {}: {}", entry.line_number, entry.line);
        }
    }
}

fn malformed(detail: &str) -> Failure {
    Failure::search(format!(
        "grep received malformed ripgrep --json output ({detail})"
    ))
}

fn metadata(
    shape: &str,
    field: &str,
    mut items: Vec<Value>,
    total: usize,
    truncated: bool,
    max_bytes: usize,
) -> Value {
    let mut result = json!({"shape": shape, (field): [], "truncated": truncated, "total": total});
    let mut sizes: Vec<_> = items.iter().map(|item| item.to_string().len()).collect();
    let mut bytes =
        result.to_string().len() + sizes.iter().sum::<usize>() + items.len().saturating_sub(1);
    if bytes > max_bytes {
        if !truncated {
            bytes -= 1;
        }
        result["truncated"] = Value::Bool(true);
        while items.len() > 1 && bytes > max_bytes {
            items.pop();
            bytes -= sizes.pop().expect("metadata item has a size") + 1;
        }
    }
    result[field] = Value::Array(items);
    result
}
