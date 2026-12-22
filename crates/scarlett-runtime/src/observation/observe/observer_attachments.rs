use serde_json::{Value, json};

use super::attachments::{
    AttachmentFilter, ObserverFilePart, PartKind, is_image_like, should_include_attachment,
};
use super::js_text::js_trim;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObserverInputAttachment {
    Image {
        image: String,
        mime_type: Option<String>,
    },
    File {
        data: String,
        mime_type: Option<String>,
        filename: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
pub struct ExtractedToolResult {
    pub result_without_attachments: Value,
    pub attachments: Vec<ObserverInputAttachment>,
}

impl ToolResultAttachment {
    fn file_part(&self) -> ObserverFilePart<'_> {
        ObserverFilePart {
            kind: self.kind,
            mime_type: self.mime_type.as_deref(),
            data: Some(&self.asset),
            filename: self.filename.as_deref(),
        }
    }

    fn is_image(&self) -> bool {
        self.kind == PartKind::Image || is_image_like(&self.file_part())
    }
}

pub(super) fn has_tool_attachments(result: &Value) -> bool {
    result["type"] == "content"
        && result["value"]
            .as_array()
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

pub fn to_observer_input(part: &ToolResultAttachment) -> ObserverInputAttachment {
    if part.is_image() {
        ObserverInputAttachment::Image {
            image: part.asset.clone(),
            mime_type: part.mime_type.clone(),
        }
    } else {
        ObserverInputAttachment::File {
            data: part.asset.clone(),
            mime_type: part.mime_type.clone(),
            filename: part.filename.clone(),
        }
    }
}

fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = (*bytes.get(index + 1)? as char).to_digit(16)?;
            let low = (*bytes.get(index + 2)? as char).to_digit(16)?;
            out.push((high * 16 + low) as u8);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn attachment_label(part: &ToolResultAttachment) -> Option<String> {
    if let Some(filename) = part
        .filename
        .as_deref()
        .map(js_trim)
        .filter(|name| !name.is_empty())
    {
        return Some(filename.to_owned());
    }
    let url = match url::Url::parse(&part.asset) {
        Ok(url) if !part.asset.starts_with("data:") => url,
        _ => return part.mime_type.clone(),
    };
    let basename = url.path().split('/').rfind(|segment| !segment.is_empty());
    match basename {
        Some(basename) => decode_uri_component(basename).or_else(|| part.mime_type.clone()),
        None => part.mime_type.clone(),
    }
}

pub fn format_attachment_placeholder(
    part: &ToolResultAttachment,
    counter: &mut AttachmentCounter,
) -> String {
    let (name, id) = if part.is_image() {
        counter.next_image_id += 1;
        ("Image", counter.next_image_id - 1)
    } else {
        counter.next_file_id += 1;
        ("File", counter.next_file_id - 1)
    };
    match attachment_label(part).filter(|label| !label.is_empty()) {
        Some(label) => format!("[{name} #{id}: {label}]"),
        None => format!("[{name} #{id}]"),
    }
}

pub fn extract_tool_result_attachments(
    mut result: Value,
    counter: &mut AttachmentCounter,
    filter: &AttachmentFilter,
) -> ExtractedToolResult {
    let Some(blocks) = content_blocks_mut(&mut result) else {
        return ExtractedToolResult {
            result_without_attachments: result,
            attachments: Vec::new(),
        };
    };
    let mut attachments = Vec::new();
    for block in blocks.iter_mut() {
        let Some(attachment) = map_block(block) else {
            continue;
        };
        if should_include_attachment(&attachment.file_part(), filter) {
            attachments.push(to_observer_input(&attachment));
        }
        let block_type = block.get("type").cloned().unwrap_or(Value::Null);
        let placeholder = format_attachment_placeholder(&attachment, counter);
        *block = json!({ "type": block_type, "placeholder": placeholder });
    }
    ExtractedToolResult {
        result_without_attachments: result,
        attachments,
    }
}

fn content_blocks_mut(result: &mut Value) -> Option<&mut Vec<Value>> {
    let record = result.as_object_mut()?;
    if record.get("type")?.as_str()? != "content" {
        return None;
    }
    match record.get_mut("value")? {
        Value::Array(blocks) => Some(blocks),
        _ => None,
    }
}
