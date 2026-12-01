use std::collections::{HashMap, HashSet};
use std::io;

use serde_json::{Value, json};

use super::unsupported;

use crate::invalid;

pub(super) fn expand_source_references(event: &mut Value, seq: u64) -> io::Result<()> {
    let Some(raw) = event.get_mut("sourceEventSeqs") else {
        return Ok(());
    };
    let entries = raw
        .as_array()
        .ok_or_else(|| invalid("sourceEventSeqs must be an array"))?;
    let mut expanded = Vec::new();
    let mut packed = false;
    for value in entries {
        if let Some(range) = value.as_array() {
            let [from, to] = range.as_slice() else {
                return Err(invalid("invalid source sequence range"));
            };
            let (from, to) = (earlier(from, seq)?, earlier(to, seq)?);
            if from > to || to - from + 1 > seq.saturating_sub(expanded.len() as u64) {
                return Err(invalid("source sequence range exceeds the source event"));
            }
            expanded.extend(from..=to);
            packed = true;
        } else {
            expanded.push(earlier(value, seq)?);
        }
    }
    if packed && expanded.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid("packed source sequence ranges must be increasing"));
    }
    if !packed && expanded.iter().collect::<HashSet<_>>().len() != expanded.len() {
        return Err(invalid("duplicate source event references"));
    }
    if packed {
        *raw = json!(expanded);
    }
    Ok(())
}

pub(super) fn remap(event: &mut Value, kind: &str, mapping: &[u64]) -> io::Result<()> {
    remap_with(event, kind, ["startSeq", "endSeq"], |value| {
        let reference = earlier(value, mapping.len() as u64)?;
        Ok(mapping[reference as usize])
    })
}

pub(super) fn remap_v1(
    event: &mut Value,
    kind: &str,
    mapping: &HashMap<u64, u64>,
) -> io::Result<()> {
    let seq = event["seq"].as_u64().expect("validated V1 sequence");
    remap_with(event, kind, ["start", "end"], |value| {
        let reference = earlier(value, seq)?;
        mapping.get(&reference).copied().ok_or_else(|| {
            unsupported(format!(
                "V1 event reference targets a consumed Assistant chunk at seq {reference}"
            ))
        })
    })
}

fn remap_with(
    event: &mut Value,
    kind: &str,
    boundaries: [&str; 2],
    map: impl Fn(&Value) -> io::Result<u64>,
) -> io::Result<()> {
    if let Some(sources) = event.get_mut("sourceEventSeqs") {
        remap_array(sources, &map)?;
    }
    if let Some(op) = event.get_mut("surfaceOp").filter(|op| *op != "append") {
        remap_field(op, boundaries[0], &map)?;
        remap_field(op, boundaries[1], &map)?;
    }
    let data = &mut event["data"];
    match kind {
        "command/done" if data.get("sourceEventSeq").is_some() => {
            remap_field(data, "sourceEventSeq", &map)
        }
        "compaction/summary" | "compaction/prune" => {
            let range = data
                .get_mut("shadowedRange")
                .ok_or_else(|| invalid("missing shadowedRange"))?;
            remap_field(range, "start", &map)?;
            remap_field(range, "end", &map)?;
            remap_array(
                data.get_mut("shadowedSeqs")
                    .ok_or_else(|| invalid("missing shadowedSeqs"))?,
                &map,
            )
        }
        "session/title" | "session/title-llm-request" => remap_array(
            data.get_mut("messageSeqs")
                .ok_or_else(|| invalid("missing title message sequences"))?,
            &map,
        ),
        "image/offload" => {
            let targets = data["targets"]
                .as_array_mut()
                .ok_or_else(|| invalid("invalid image offload targets"))?;
            for target in targets {
                remap_field(target, "seq", &map)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn earlier(value: &Value, seq: u64) -> io::Result<u64> {
    value
        .as_u64()
        .filter(|reference| *reference < seq)
        .ok_or_else(|| invalid("event reference must identify an earlier source event"))
}

fn remap_field(
    value: &mut Value,
    key: &str,
    map: impl Fn(&Value) -> io::Result<u64>,
) -> io::Result<()> {
    let field = value
        .get_mut(key)
        .ok_or_else(|| invalid(format!("missing event reference {key}")))?;
    *field = json!(map(field)?);
    Ok(())
}

fn remap_array(value: &mut Value, map: impl Fn(&Value) -> io::Result<u64>) -> io::Result<()> {
    let refs = value
        .as_array_mut()
        .ok_or_else(|| invalid("event references must be an array"))?;
    for reference in refs {
        *reference = json!(map(reference)?);
    }
    Ok(())
}
