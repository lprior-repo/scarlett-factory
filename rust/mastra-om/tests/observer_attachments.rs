//! Replays the `attachments` groups of the dist vectors (`fixtures/observer-format-dist-vectors.json`,
//! extracted by `fixtures/dump-observer-format-vectors.mjs`) against `format_attachment_placeholder`
//! and `extract_tool_result_attachments`.

use mastra_om::observe::attachments::{AttachmentFilter, PartKind};
use mastra_om::observe::observer_attachments::{
    AttachmentCounter, ObserverInputAttachment, ToolResultAttachment,
    extract_tool_result_attachments, format_attachment_placeholder,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn vectors() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("fixtures/observer-format-dist-vectors.json"))
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    value.get(key).ok_or_else(|| format!("missing {key}"))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    field(value, key)?
        .as_str()
        .ok_or_else(|| format!("{key} is not a string"))
}

fn optional_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    field(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{key} is not an array"))
}

fn counter_from(value: &Value) -> Result<AttachmentCounter, String> {
    let read = |key: &str| {
        field(value, key)?
            .as_u64()
            .ok_or_else(|| format!("{key} is not a number"))
    };
    Ok(AttachmentCounter {
        next_image_id: read("nextImageId")?,
        next_file_id: read("nextFileId")?,
    })
}

/// A dist attachment part (`type: "image"` with `image`, or `type: "file"` with `data`) as the
/// placeholder formatter sees it.
fn part_attachment(part: &Value) -> Result<ToolResultAttachment, String> {
    let (kind, asset) = match text(part, "type")? {
        "image" => (PartKind::Image, text(part, "image")?),
        "file" => (PartKind::File, text(part, "data")?),
        other => return Err(format!("unknown part type {other}")),
    };
    Ok(ToolResultAttachment {
        kind,
        asset: asset.to_owned(),
        mime_type: optional_text(part, "mimeType"),
        filename: optional_text(part, "filename"),
    })
}

fn filter_from(value: &Value) -> Result<AttachmentFilter, String> {
    match value {
        Value::Bool(true) => Ok(AttachmentFilter::All),
        Value::Bool(false) => Ok(AttachmentFilter::Nothing),
        Value::Array(patterns) if patterns.is_empty() => Ok(AttachmentFilter::Mimes(Vec::new())),
        Value::Array(patterns) => patterns
            .iter()
            .map(|pattern| {
                pattern
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "filter pattern is not a string".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()
            .map(AttachmentFilter::Mimes),
        other => Err(format!("unsupported filter {other}")),
    }
}

/// The dist attachment shape: absent optional keys are omitted, as `JSON.stringify` does.
fn input_json(attachment: &ObserverInputAttachment) -> Value {
    let value = match attachment {
        ObserverInputAttachment::Image { image, mime_type } => {
            json!({ "type": "image", "image": image, "mimeType": mime_type })
        }
        ObserverInputAttachment::File {
            data,
            mime_type,
            filename,
        } => json!({
            "type": "file",
            "data": data,
            "mimeType": mime_type,
            "filename": filename,
        }),
    };
    let mut value = value;
    if let Value::Object(map) = &mut value {
        map.retain(|_, field| !field.is_null());
    }
    value
}

#[test]
fn placeholders_match_dist() -> TestResult {
    let vectors = vectors()?;
    let groups = field(&vectors, "attachments")?;
    for case in array(groups, "placeholder")? {
        let name = text(case, "name")?;
        let mut counter = counter_from(field(case, "counter")?)?;
        let mut placeholders = Vec::new();
        for part in array(case, "parts")? {
            let attachment = part_attachment(part)?;
            placeholders.push(format_attachment_placeholder(&attachment, &mut counter));
        }
        let expected: Vec<String> = array(case, "placeholders")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "placeholder is not a string".to_owned())
            })
            .collect::<Result<_, _>>()?;
        assert_eq!(placeholders, expected, "{name}");
        assert_eq!(
            counter,
            counter_from(field(case, "counterAfter")?)?,
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn extract_tool_result_attachments_matches_dist() -> TestResult {
    let vectors = vectors()?;
    let groups = field(&vectors, "attachments")?;
    for case in array(groups, "extract")? {
        let name = text(case, "name")?;
        let mut counter = counter_from(field(case, "counter")?)?;
        let result = field(case, "result")?.clone();
        let filter = filter_from(field(case, "filter")?)?;
        let extracted = extract_tool_result_attachments(result, &mut counter, &filter);
        assert_eq!(
            extracted.result_without_attachments,
            *field(case, "resultWithoutAttachments")?,
            "{name}"
        );
        let attachments: Vec<Value> = extracted.attachments.iter().map(input_json).collect();
        assert_eq!(
            attachments.as_slice(),
            array(case, "attachments")?,
            "{name}"
        );
        assert_eq!(
            counter,
            counter_from(field(case, "counterAfter")?)?,
            "{name}"
        );
    }
    Ok(())
}
