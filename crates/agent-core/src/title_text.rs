//! Text rules from the Apache-2.0 dsh-session-title package in DSH 0.2.2-rc.5.

fn skip_osc(rest: &str) -> Option<usize> {
    let body = rest
        .strip_prefix("\x1b]")
        .or_else(|| rest.strip_prefix('\u{9d}'))?;
    let start = rest.len() - body.len();
    for (offset, character) in body.char_indices() {
        if character == '\x07' {
            return Some(start + offset + 1);
        }
        if character == '\x1b' && body.as_bytes().get(offset + 1) == Some(&b'\\') {
            return Some(start + offset + 2);
        }
    }
    Some(rest.len())
}

fn skip_csi(rest: &str) -> Option<usize> {
    let body = rest
        .strip_prefix("\x1b[")
        .or_else(|| rest.strip_prefix('\u{9b}'))?;
    let mut at = body
        .bytes()
        .take_while(|byte| (b'0'..=b'?').contains(byte))
        .count();
    at += body[at..]
        .bytes()
        .take_while(|byte| (b' '..=b'/').contains(byte))
        .count();
    body.as_bytes()
        .get(at)
        .filter(|byte| (b'@'..=b'~').contains(*byte))?;
    Some(rest.len() - body.len() + at + 1)
}

fn skip_esc(rest: &str) -> Option<usize> {
    let body = rest.strip_prefix('\x1b')?;
    body.as_bytes()
        .first()
        .filter(|byte| (b'@'..=b'_').contains(*byte))?;
    Some(2)
}

fn strip_escapes(text: &str, skip: impl Fn(&str) -> Option<usize>) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        if let Some(bytes) = skip(rest) {
            rest = &rest[bytes..];
        } else {
            output.push(character);
            rest = &rest[character.len_utf8()..];
        }
    }
    output
}

pub(crate) fn clean(text: &str) -> String {
    let without_escapes;
    let text = if text.contains(['\x1b', '\u{9b}', '\u{9d}']) {
        without_escapes = strip_escapes(
            &strip_escapes(&strip_escapes(text, skip_osc), skip_csi),
            skip_esc,
        );
        &without_escapes
    } else {
        text
    };
    let mut cleaned = String::with_capacity(text.len());
    let mut space = false;
    for character in text.chars() {
        if matches!(character, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f'..='\u{9f}'
            | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}' | '\u{feff}')
        {
            continue;
        }
        if character.is_whitespace() {
            space = !cleaned.is_empty();
        } else {
            if space {
                cleaned.push(' ');
                space = false;
            }
            cleaned.push(character);
        }
    }
    cleaned
}

pub(crate) fn fallback(cleaned: &str, words: usize, bytes: usize) -> &str {
    let word_end = cleaned
        .match_indices(' ')
        .nth(words - 1)
        .map_or(cleaned.len(), |(i, _)| i);
    let end = cleaned.floor_char_boundary(word_end.min(bytes));
    cleaned[..end].trim_end_matches(' ')
}
