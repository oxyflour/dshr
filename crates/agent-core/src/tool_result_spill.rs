use std::borrow::Cow;
use std::io;

use serde_json::{Value, json};

use crate::invalid;
use crate::token_meter::utf16_len;

const GAP: &str = "\n\n[...]\n\n";
pub const SPILL_READ_HINT: &str =
    "Use read with offset/limit, or grep this path to search within it.";

fn price(text: &str) -> u64 {
    4 + utf16_len(text).div_ceil(4) as u64
}

/// Save the full ordered text first so the retained result always has a recovery path.
pub fn retain_tool_text(
    content: &[Value],
    max_tokens: u64,
    save: impl FnOnce(&str) -> io::Result<String>,
) -> io::Result<Option<Vec<Value>>> {
    let text = |block: &Value| block["type"] == "text" && block["text"].is_string();
    let Some(tokens) = content.iter().try_fold(0, |total, block| {
        if !text(block) {
            return None;
        }
        block["text"].as_str().map(|text| total + price(text))
    }) else {
        return Ok(None);
    };
    if tokens <= max_tokens {
        return Ok(None);
    }

    let texts = content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>();
    let full = match texts.as_slice() {
        [text] => Cow::Borrowed(*text),
        _ => Cow::Owned(texts.concat()),
    };
    let locator = save(&full)?;
    let footer = |bytes| {
        format!(
            "(Omitted {bytes} bytes. Full formatted result stored at: {locator}. {SPILL_READ_HINT})"
        )
    };
    let worst_footer = footer(full.len());
    if price(&worst_footer) > max_tokens {
        return Err(invalid("spill notice exceeds maxInlineTokens"));
    }
    let reserve = price(GAP) + price(&format!("\n\n{worst_footer}"));
    let budget = max_tokens.saturating_sub(reserve);

    let mut preview = String::new();
    let mut first = 0;
    let mut split_bytes = 0;
    let mut head_budget = budget.div_ceil(2);
    while let Some(text) = texts.get(first) {
        let cost = price(text);
        if cost <= head_budget {
            preview.push_str(text);
            head_budget -= cost;
            first += 1;
            continue;
        }
        let head = fit_end(text, head_budget, false);
        split_bytes = head.len();
        preview.push_str(head);
        break;
    }

    let mut tail = Vec::new();
    let mut tail_budget = budget / 2;
    for (index, text) in texts.iter().enumerate().skip(first).rev() {
        let text = if index == first {
            &text[split_bytes..]
        } else {
            text
        };
        let cost = price(text);
        if cost <= tail_budget {
            tail.push(text);
            tail_budget -= cost;
            continue;
        }
        let kept = fit_end(text, tail_budget, true);
        if !kept.is_empty() {
            tail.push(kept);
        }
        break;
    }
    let text_kept = preview.len() + tail.iter().map(|part| part.len()).sum::<usize>();
    if first != 0 || split_bytes != 0 || !tail.is_empty() {
        preview.push_str(GAP);
        for text in tail.into_iter().rev() {
            preview.push_str(text);
        }
        preview.push_str("\n\n");
    }
    preview.push_str(&footer(full.len() - text_kept));
    Ok(Some(vec![json!({"type": "text", "text": preview})]))
}

// The heuristic is four UTF-16 code units per token and four tokens of framing.
fn fit_end(text: &str, budget: u64, tail: bool) -> &str {
    let mut remaining = budget.saturating_sub(4).saturating_mul(4);
    if text.is_ascii() {
        let kept = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(text.len());
        return if tail {
            &text[text.len() - kept..]
        } else {
            &text[..kept]
        };
    }
    if tail {
        let mut start = text.len();
        for (index, ch) in text.char_indices().rev() {
            let units = ch.len_utf16() as u64;
            if units > remaining {
                break;
            }
            remaining -= units;
            start = index;
        }
        &text[start..]
    } else {
        for (index, ch) in text.char_indices() {
            let units = ch.len_utf16() as u64;
            if units > remaining {
                return &text[..index];
            }
            remaining -= units;
        }
        text
    }
}
