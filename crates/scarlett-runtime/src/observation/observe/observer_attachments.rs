use serde_json::Value;

use super::attachments::PartKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachmentCounter {
    pub next_image_id: u64,
    pub next_file_id: u64,
}

impl Default for AttachmentCounter {
    fn default() -> Self {
        Self {
            next_image_id: 1,
            next_file_id: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResultAttachment {
    pub kind: PartKind,
    pub asset: String,
    pub mime_type: Option<String>,
    pub filename: Option<String>,
}

impl ToolResultAttachment {}

pub(super) fn has_tool_attachments(result: &Value) -> bool {
    result.get("type").and_then(Value::as_str) == Some("content")
        && result
            .get("value")
            .and_then(Value::as_array)
            .is_some_and(|parts| parts.iter().any(|part| map_block(part).is_some()))
}

fn map_block(block: &Value) -> Option<ToolResultAttachment> {
    let block = block.as_object()?;
    let str_field = |key: &str| block.get(key).and_then(Value::as_str).map(str::to_owned);
    let media_type = str_field("mediaType");
    let truthy_media = media_type.as_deref().filter(|media| !media.is_empty());
    let data_uri = |data: &str| match truthy_media {
        Some(media) => format!("data:{media};base64,{data}"),
        None => data.to_owned(),
    };
    let image = |asset: String| ToolResultAttachment {
        kind: PartKind::Image,
        asset,
        mime_type: media_type.clone(),
        filename: None,
    };
    let file = |asset: String, filename: Option<String>| ToolResultAttachment {
        kind: PartKind::File,
        asset,
        mime_type: media_type.clone(),
        filename,
    };
    match block.get("type")?.as_str()? {
        "image-data" => Some(image(data_uri(&str_field("data")?))),
        "image-url" => Some(image(str_field("url")?)),
        "media" => {
            let mime = truthy_media?;
            let uri = format!("data:{mime};base64,{}", str_field("data")?);
            if mime.to_lowercase().starts_with("image/") {
                Some(image(uri))
            } else {
                Some(file(uri, None))
            }
        }
        "file-data" => Some(file(data_uri(&str_field("data")?), str_field("filename"))),
        "file-url" => Some(file(str_field("url")?, str_field("filename"))),
        _ => None,
    }
}
