//! Pure GitLab API issue normalization.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/api.js` (`normalizeIssue`, 280–288).
//! The API client calls this on each element returned by `listIssues` and on the
//! issue selected by `getIssue`; endpoint selection, 404 handling, and transport
//! are outside this projection.

use serde_json::{Map, Value};

/// Converts GitLab's mixed `labels` entries into names and preserves object entries
/// separately as `labelDetails`, leaving all other issue fields unchanged.
///
/// GitLab issue responses are objects whose `labels` field is an array, null, or
/// absent. Null and absent labels normalize to an empty array, as in the source.
pub fn normalize_issue(response: Value) -> Result<Map<String, Value>, &'static str> {
    let mut issue = match response {
        Value::Object(issue) => issue,
        Value::Null => {
            return Err("Cannot destructure property 'labels' of 'response' as it is null.");
        }
        Value::Array(values) => values
            .into_iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        Value::String(text) => text
            .encode_utf16()
            .enumerate()
            .map(|(index, unit)| {
                char::from_u32(u32::from(unit))
                    .map(|ch| (index.to_string(), Value::String(ch.into())))
                    .ok_or("Issue string contains an unpaired UTF-16 code unit in object spread")
            })
            .collect::<Result<_, _>>()?,
        Value::Bool(_) | Value::Number(_) => Map::new(),
    };
    let labels = match issue.shift_remove("labels") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(labels)) => labels,
        Some(_) => return Err("(labels ?? []).filter is not a function"),
    };
    let mut names = Vec::with_capacity(labels.len());
    let mut details = Vec::new();
    for label in labels {
        match label {
            Value::String(_) => names.push(label),
            Value::Null => return Err("Cannot read properties of null (reading 'name')"),
            detail => {
                names.push(detail.get("name").cloned().unwrap_or(Value::Null));
                details.push(detail);
            }
        }
    }
    issue.insert("labels".to_owned(), Value::Array(names));
    if !details.is_empty() {
        issue.insert("labelDetails".to_owned(), Value::Array(details));
    }
    Ok(issue)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::normalize_issue;

    #[test]
    fn normalizes_mixed_labels_and_preserves_other_issue_fields() {
        let issue = json!({
            "iid": 17,
            "title": "Bug",
            "labels": ["urgent", {"name": "backend", "color": "#123456"}],
            "labelDetails": [{"name": "stale"}]
        });

        assert_eq!(
            normalize_issue(issue).map(Value::Object),
            Ok(json!({
                "iid": 17,
                "title": "Bug",
                "labels": ["urgent", "backend"],
                "labelDetails": [{"name": "backend", "color": "#123456"}]
            }))
        );
    }

    #[test]
    fn null_and_missing_labels_become_empty_and_existing_details_survive_without_details() {
        let null_labels = json!({"iid": 1, "labels": null, "labelDetails": [{"name": "original"}]});
        let missing_labels = json!({"iid": 2});

        assert_eq!(
            normalize_issue(null_labels).map(Value::Object),
            Ok(json!({"iid": 1, "labels": [], "labelDetails": [{"name": "original"}]}))
        );
        assert_eq!(
            normalize_issue(missing_labels).map(Value::Object),
            Ok(json!({"iid": 2, "labels": []}))
        );
    }

    #[test]
    fn only_non_string_label_entries_are_exposed_as_details() {
        let issue = json!({"labels": ["", {"name": "design", "color": "#abcdef"}]});

        assert_eq!(
            normalize_issue(issue).map(Value::Object),
            Ok(json!({
                "labels": ["", "design"],
                "labelDetails": [{"name": "design", "color": "#abcdef"}]
            }))
        );
    }

    #[test]
    fn null_label_entry_is_not_a_missing_labels_list() {
        assert_eq!(
            normalize_issue(json!({"labels": ["valid", null]})),
            Err("Cannot read properties of null (reading 'name')")
        );
    }

    #[test]
    fn spreads_enumerable_positions_and_rejects_null() {
        for (input, expected) in [
            (json!("ab"), json!({"0": "a", "1": "b", "labels": []})),
            (
                json!([{"state": "opened"}]),
                json!({"0": {"state":"opened"}, "labels": []}),
            ),
            (json!(false), json!({"labels": []})),
        ] {
            assert_eq!(normalize_issue(input).map(Value::Object), Ok(expected));
        }
        assert_eq!(
            normalize_issue(Value::Null),
            Err("Cannot destructure property 'labels' of 'response' as it is null.")
        );
    }
}
