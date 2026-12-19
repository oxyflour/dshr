use std::{ops::Range, sync::LazyLock};

use regex::Regex;

static MATCH_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"-----BEGIN |://|sk-|AIza|gh[opusr]_|github_pat_|glpat-|npm_|hf_|",
        r"AKIA|ASIA|LTAI|AKID|xox[abprs]-|[sr]k_(?:live|test)_|whsec_|eyJ",
    ))
    .expect("credential format prefixes")
});
static KEY_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^-----BEGIN [A-Z0-9 ]{0,40}PRIVATE KEY-----").expect("private key header")
});
static KEY_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----END [A-Z0-9 ]{0,40}PRIVATE KEY-----").expect("private key footer")
});
static WHOLE_URL_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)[a-z][a-z0-9+.-]{1,15}$").expect("credential address scheme")
});

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Format {
    PrivateKey,
    Password,
    Token,
}

struct Match {
    range: Range<usize>,
    format: Format,
}

pub(super) fn mask_text(text: &str) -> String {
    let mut masked = String::new();
    let mut cursor = 0;
    for item in credential_matches(text) {
        masked.push_str(&text[cursor..item.range.start]);
        masked.push_str(&mask(&text[item.range.clone()], item.format));
        cursor = item.range.end;
    }
    masked.push_str(&text[cursor..]);
    masked
}

fn credential_matches(text: &str) -> Vec<Match> {
    let mut cursor = 0;
    let mut matches = Vec::new();
    let mut key_footer: Option<Range<usize>> = None;
    while let Some(prefix) = MATCH_START.find_at(text, cursor) {
        // A key header can start at the last hyphen of a preceding format.
        cursor = prefix.start() + 1;
        let at = prefix.start();
        let range = match prefix.as_str() {
            "-----BEGIN " => {
                let Some(header) = KEY_HEADER.find(&text[at..]) else {
                    continue;
                };
                let after_header = at + header.end();
                if key_footer
                    .as_ref()
                    .is_none_or(|end| end.start < after_header)
                {
                    key_footer = Some(
                        KEY_END
                            .find_at(text, after_header)
                            .map_or(text.len()..text.len(), |end| end.range()),
                    );
                }
                at..key_footer.as_ref().expect("key block end").end
            }
            "://" => {
                let Some(range) = password_range(text, at, prefix.end()) else {
                    continue;
                };
                range
            }
            token => {
                if at > 0 && word(text.as_bytes()[at - 1]) {
                    continue;
                }
                let Some(end) = token_end(text.as_bytes(), token, prefix.end()) else {
                    continue;
                };
                at..end
            }
        };
        let format = match prefix.as_str() {
            "-----BEGIN " => Format::PrivateKey,
            "://" => Format::Password,
            _ => Format::Token,
        };
        matches.push(Match { range, format });
    }
    matches.sort_by_key(|item| (item.range.start, item.format));
    let mut merged: Vec<Match> = Vec::with_capacity(matches.len());
    for item in matches {
        if let Some(previous) = merged.last_mut()
            && item.range.start < previous.range.end
        {
            previous.range.end = previous.range.end.max(item.range.end);
        } else {
            merged.push(item);
        }
    }
    merged
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn key_char(byte: u8) -> bool {
    word(byte) || byte == b'-'
}

fn run_end(text: &[u8], start: usize, accepts: impl Fn(u8) -> bool) -> usize {
    start
        + text[start..]
            .iter()
            .take_while(|&&byte| accepts(byte))
            .count()
}

fn token_end(text: &[u8], prefix: &str, start: usize) -> Option<usize> {
    let alnum = |byte: u8| byte.is_ascii_alphanumeric();
    let upper = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
    let dash = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    let (accepts, min, max): (fn(u8) -> bool, usize, Option<usize>) = match prefix {
        "sk-" | "glpat-" => (key_char, 20, None),
        "AIza" => (key_char, 35, None),
        "eyJ" => (key_char, 8, Some(2048)),
        "github_pat_" => (word, 22, None),
        "hf_" => (alnum, 30, None),
        "AKIA" | "ASIA" => (upper, 16, Some(16)),
        "LTAI" => (alnum, 12, Some(20)),
        "AKID" => (alnum, 28, Some(36)),
        "xoxa-" | "xoxb-" | "xoxp-" | "xoxr-" | "xoxs-" => (dash, 10, None),
        "sk_live_" | "sk_test_" | "rk_live_" | "rk_test_" => (alnum, 16, None),
        "whsec_" => (alnum, 24, None),
        _ => (alnum, 36, None),
    };
    let end = run_end(text, start, accepts);
    let length = end - start;
    if length < min || max.is_some_and(|limit| length > limit) {
        return None;
    }
    match prefix {
        "sk-" => text[start..end]
            .iter()
            .take(256)
            .any(u8::is_ascii_digit)
            .then_some(end),
        "AIza" => Some(start + min),
        "eyJ" => {
            if !text[end..].starts_with(b".eyJ") {
                return None;
            }
            let payload = end + 4;
            let signature = run_end(text, payload, key_char);
            if signature - payload < min || text.get(signature) != Some(&b'.') {
                return None;
            }
            let end = run_end(text, signature + 1, key_char);
            (end - signature > min).then_some(end)
        }
        _ if max.is_some() && text.get(end).is_some_and(|&byte| word(byte)) => None,
        _ => Some(end),
    }
}

fn password_range(text: &str, scheme_end: usize, authority: usize) -> Option<Range<usize>> {
    // Bound the scheme scan by the longest valid scheme and its preceding byte.
    let start = text.floor_char_boundary(scheme_end.saturating_sub(17));
    if !WHOLE_URL_SCHEME.is_match(&text[start..scheme_end]) {
        return None;
    }
    let end_part = |from: usize, user: bool| {
        text[from..]
            .char_indices()
            .find(|&(_, c)| {
                matches!(c, '/' | '@' | '?' | '#' | '\u{feff}')
                    || (c.is_whitespace() && c != '\u{85}')
                    || (user && c == ':')
            })
            .map_or(text.len(), |(offset, _)| from + offset)
    };
    let user_end = end_part(authority, true);
    if text.as_bytes().get(user_end) != Some(&b':')
        || text[authority..user_end].encode_utf16().count() > 256
    {
        return None;
    }
    let start = user_end + 1;
    let end = end_part(start, false);
    (end > start && text.as_bytes().get(end) == Some(&b'@')).then_some(start..end)
}

fn mask(raw: &str, format: Format) -> String {
    let (start, end) = match format {
        Format::Token => (8, raw.len()),
        Format::Password => (0, raw.len()),
        Format::PrivateKey => {
            let start = raw.find('\n').map_or(0, |index| index + 1);
            let end = raw[start..]
                .rfind("\n-----END")
                .map_or(raw.len(), |index| start + index);
            (start, end)
        }
    };
    let mut masked = String::with_capacity(raw.len());
    masked.push_str(&raw[..start]);
    masked.extend(
        raw[start..end]
            .chars()
            .map(|ch| if matches!(ch, '\r' | '\n') { ch } else { '*' }),
    );
    masked.push_str(&raw[end..]);
    masked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_the_same_ranges_as_the_locked_web_matcher() {
        let fake = "sk-fixtureTOKEN1abcdefghijklm";
        let examples = [
            (
                format!("开头 {fake} 尾巴"),
                vec!["sk-fixtu*********************"],
            ),
            (
                "Email test@example.invalid and sk-short and user=fixture".into(),
                vec![],
            ),
            (
                "eyJabcdefgh.eyJabcdefgh.abcdefgh".into(),
                vec!["eyJabcde************************"],
            ),
            (
                format!("https://sample:{fake}@example.invalid/end"),
                vec!["*****************************"],
            ),
            ("https://:密码😀@example.invalid/".into(), vec!["***"]),
            (
                "xoxb-fakeToken1Example and LTAI01234567890123".into(),
                vec!["xoxb-fak**************", "LTAI0123**********"],
            ),
            (
                format!("dos{fake} ghp_123456789012345678901234567890123456"),
                vec!["ghp_1234********************************"],
            ),
            (
                "-----BEGIN TEST PRIVATE KEY-----\n虚拟⚿一\r\nXYZ\n-----END TEST PRIVATE KEY-----"
                    .into(),
                vec![
                    "-----BEGIN TEST PRIVATE KEY-----\n****\r\n***\n-----END TEST PRIVATE KEY-----",
                ],
            ),
            (
                "-----BEGIN TEST PRIVATE KEY-----\n虚拟⚿一".into(),
                vec!["-----BEGIN TEST PRIVATE KEY-----\n****"],
            ),
        ];
        for (text, expected) in examples {
            let masked: Vec<_> = credential_matches(&text)
                .iter()
                .map(|item| mask(&text[item.range.clone()], item.format))
                .collect();
            assert_eq!(masked, expected);
        }
        assert_eq!(
            mask_text(&format!("开头 {fake} 尾巴")),
            "开头 sk-fixtu********************* 尾巴"
        );
    }
}
