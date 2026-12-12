use std::{ops::Range, sync::LazyLock};

use regex::Regex;
use serde_json::Value;

static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"@"[^"\r\n]+"|@\S+"#).expect("file reference grammar"));

pub(super) fn sent_references(text: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    REFERENCE.find_iter(text).filter_map(|matched| {
        let token = matched.as_str();
        if token.starts_with("@[")
            || text[..matched.start()]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_whitespace())
        {
            return None;
        }
        let (raw, path) = if let Some(quoted) = token.strip_prefix("@\"") {
            (token, quoted.strip_suffix('"')?)
        } else {
            let raw = token.trim_end_matches([
                '.', ',', ';', ':', '!', '?', '，', '。', '；', '：', '！', '？',
            ]);
            (raw, raw.strip_prefix('@')?)
        };
        (!path.is_empty()).then_some((matched.start()..matched.start() + raw.len(), path))
    })
}

pub(super) fn session_reference_labels(event: &Value) -> Vec<String> {
    event["data"]["source"]["references"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|reference| {
            reference["label"]
                .as_str()
                .filter(|label| !label.is_empty())
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::sent_references;

    #[test]
    fn recognizes_sent_file_and_folder_mentions() {
        let text = r#"mail@example.test @"my folder/notes.txt"， @docs/ @plain.rs! @[label](dsh-session:Zm9v)"#;
        let references = sent_references(text)
            .map(|(_, path)| path)
            .collect::<Vec<_>>();
        assert_eq!(references, ["my folder/notes.txt", "docs/", "plain.rs"]);
    }
}
