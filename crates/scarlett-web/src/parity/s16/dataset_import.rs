use dioxus::prelude::*;
use serde_json::{Map, Value};

use super::models::NewItem;
use super::views_datasets::batch_add_items;

const MAX_IMPORT_ITEMS: usize = 1_000;
const MAX_IMPORT_BYTES: usize = 1_000_000;

pub fn parse_json_items(source: &str) -> Result<Vec<NewItem>, String> {
    if source.len() > MAX_IMPORT_BYTES {
        return Err(format!(
            "JSON import must be at most {MAX_IMPORT_BYTES} bytes"
        ));
    }
    let value: Value =
        serde_json::from_str(source).map_err(|error| format!("Invalid JSON: {error}"))?;
    let rows = match &value {
        Value::Array(rows) => rows,
        Value::Object(object) => object
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| "JSON must be an array or an object with an items array".to_owned())?,
        _ => return Err("JSON must be an array or an object with an items array".to_owned()),
    };
    if rows.is_empty() {
        return Err("JSON import contains no items".to_owned());
    }
    if rows.len() > MAX_IMPORT_ITEMS {
        return Err(format!(
            "JSON import is limited to {MAX_IMPORT_ITEMS} items"
        ));
    }
    rows.iter()
        .enumerate()
        .map(|(index, row)| json_item(row, index))
        .collect()
}

fn json_item(row: &Value, index: usize) -> Result<NewItem, String> {
    let object = row
        .as_object()
        .ok_or_else(|| format!("Item {} must be an object", index + 1))?;
    let input = object
        .get("input")
        .cloned()
        .ok_or_else(|| format!("Item {} is missing input", index + 1))?;
    let ground_truth = optional_field(object, "groundTruth");
    let metadata = match optional_field(object, "metadata") {
        Some(Value::Object(metadata)) => Some(metadata.into_iter().collect()),
        Some(_) => return Err(format!("Item {} metadata must be an object", index + 1)),
        None => None,
    };
    Ok(NewItem {
        input,
        ground_truth,
        metadata,
    })
}

fn optional_field(object: &Map<String, Value>, field: &str) -> Option<Value> {
    object.get(field).filter(|value| !value.is_null()).cloned()
}

#[component]
pub fn JsonImport(
    project_id: String,
    dataset_id: String,
    on_imported: EventHandler<()>,
) -> Element {
    let mut source = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut message = use_signal(|| None::<String>);
    let placeholder = r#"[{"input":{"question":"..."},"groundTruth":{"answer":"..."}}]"#;
    rsx! {
        section { class: "parity-panel", aria_labelledby: "json-import-title",
            h2 { id: "json-import-title", "Import JSON" }
            label { r#for: "dataset-json-file", "JSON file" }
            input {
                id: "dataset-json-file",
                r#type: "file",
                accept: ".json,application/json",
                onchange: move |event: FormEvent| async move {
                    error.set(None);
                    message.set(None);
                    let Some(file) = event.files().into_iter().next() else {
                        return;
                    };
                    if file.size() > MAX_IMPORT_BYTES as u64 {
                        error.set(Some(format!("JSON import must be at most {MAX_IMPORT_BYTES} bytes")));
                        return;
                    }
                    match file.read_string().await {
                        Ok(text) => source.set(text),
                        Err(failure) => error.set(Some(format!("Could not read the file: {failure}"))),
                    }
                },
            }
            label { r#for: "dataset-json-source", "JSON items" }
            textarea {
                id: "dataset-json-source",
                placeholder: "{placeholder}",
                value: source.read().clone(),
                oninput: move |event| {
                    source.set(event.value());
                    error.set(None);
                    message.set(None);
                },
            }
            button {
                r#type: "button",
                disabled: *pending.read() || source.read().trim().is_empty(),
                onclick: move |_| {
                    let items = parse_json_items(source.read().trim());
                    if let Err(failure) = items {
                        error.set(Some(failure));
                        return;
                    }
                    let Ok(items) = items else {
                        return;
                    };
                    pending.set(true);
                    error.set(None);
                    message.set(None);
                    let project_id = project_id.clone();
                    let dataset_id = dataset_id.clone();
                    spawn(async move {
                        let result = batch_add_items(&project_id, &dataset_id, &items).await;
                        pending.set(false);
                        match result {
                            Ok(count) => {
                                message.set(Some(match count {
                                    Some(count) => format!("Imported {count} items"),
                                    None => "Import completed; refresh the dataset to reconcile the imported items.".to_owned(),
                                }));
                                source.set(String::new());
                                on_imported.call(());
                            }
                            Err(failure) => error.set(Some(format!("Import failed: {failure}. Refresh the dataset before retrying; the outcome may be uncertain."))),
                        }
                    });
                },
                if *pending.read() { "Importing…" } else { "Import JSON items" }
            }
            if let Some(failure) = error.read().as_ref() {
                p { class: "parity-error", role: "alert", "{failure}" }
            }
            if let Some(success) = message.read().as_ref() {
                p { role: "status", "{success}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_import_accepts_arrays_and_item_envelopes() {
        let items = parse_json_items(
            r#"{"items":[{"input":{"question":"q"},"groundTruth":"a","metadata":{"source":"test"}}]}"#,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].input, json!({"question":"q"}));
        assert_eq!(items[0].ground_truth, Some(json!("a")));
    }

    #[test]
    fn json_import_rejects_invalid_rows_and_empty_batches() {
        assert!(parse_json_items("[]").is_err());
        assert!(parse_json_items("[{\"groundTruth\":\"a\"}]").is_err());
        assert!(parse_json_items("[{\"input\":1,\"metadata\":[]}]").is_err());
        assert!(parse_json_items("null").is_err());
    }
}
