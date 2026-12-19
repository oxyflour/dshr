use serde_json::Value;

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
