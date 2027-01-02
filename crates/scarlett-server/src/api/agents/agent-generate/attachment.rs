use super::{AgentProvider, WireKind};
use base64::{Engine, engine::general_purpose::STANDARD};
use rig_core::completion::message::{
    DocumentContent, DocumentData, DocumentMediaType, DocumentSourceKind, Image, ImageMediaType,
    UserContent,
};
use scarlett_runtime::turn::FactoryError;
use serde_json::{Value, json};
use std::borrow::Cow;

#[derive(Clone)]
pub(super) struct Attachment<'a> {
    pub data: Cow<'a, str>,
    pub mime: &'a str,
    pub name: Option<&'a str>,
    pub older_data: bool,
}

impl<'a> Attachment<'a> {
    pub fn parse(part: &'a Value, image: bool) -> Result<Self, String> {
        let field = |key: &str| part[key].as_str().filter(|s| !s.is_empty());
        let older_data = !image && field("mediaType").is_none() && field("mimeType").is_some();
        let mime = if image {
            field("mediaType")
                .or_else(|| field("mimeType"))
                .or_else(|| image_data_uri_mime(part))
                .or_else(|| raw_image_mime(part))
                .map_or_else(|| "image/jpeg", |mime| mime)
        } else {
            field("mediaType")
                .or_else(|| field("mimeType"))
                .or_else(|| image_data_uri_mime(part))
                .unwrap_or("application/octet-stream")
        };
        let name = if image { None } else { field("filename") };
        let data = match part.get("data").or_else(|| part.get("image")) {
            None if older_data => Cow::Borrowed(""),
            None => {
                let url = part.get("url")
                    .ok_or("Invalid AIV5 data part in getDataStringFromAIV5DataPart")?;
                if url.is_object() {
                    inline_data(url, mime, older_data)?
                } else {
                    let url = url.as_str()
                        .ok_or("Invalid AIV5 data part in getDataStringFromAIV5DataPart")?;
                    if image { normalize_data(url, mime) } else { Cow::Borrowed(url) }
                }
            }
            Some(data) if image && data.as_str() == Some("") => Cow::Borrowed(""),
            Some(data) => inline_data(data, mime, older_data)?,
        };
        Ok(Self {
            data,
            mime,
            name,
            older_data,
        })
    }

    pub fn message_part(&self, mut fields: Value) -> Value {
        fields["type"] = json!("file");
        fields["data"] = if self.older_data && fields.get("mediaType").is_some() {
            json!(normalize_data(&self.data, self.mime))
        } else {
            json!(self.data)
        };
        if let Some(name) = self.name {
            fields["filename"] = json!(name);
        }
        fields
    }

    pub fn external(&self) -> bool {
        !self.data.starts_with("data:") && url::Url::parse(&self.data).is_ok()
    }

    pub fn retries_as_text(&self) -> bool {
        !self.external() && !self.mime.starts_with("image/") && self.mime != "application/pdf"
    }

    pub(super) fn image_url(&self) -> Option<&str> {
        let scheme = self.data.split_once(':')?.0;
        if !self.mime.starts_with("image/")
            || !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        {
            return None;
        }
        let url = url::Url::parse(&self.data).ok()?;
        matches!(url.scheme(), "http" | "https").then_some(self.data.as_ref())
    }

    pub fn chat_image_url(&self) -> Option<Value> {
        if !self.mime.starts_with("image/") {
            return None;
        }
        let url = if let Some(url) = self.image_url() {
            url
        } else {
            let (metadata, payload) = self.data.strip_prefix("data:")?.split_once(',')?;
            if metadata.split(';').next()? != self.mime {
                return None;
            }
            let bytes = STANDARD.decode(payload).ok()?;
            ImageMediaType::sniff(&bytes)?;
            self.data.as_ref()
        };
        Some(json!({"type":"image_url","image_url":{"url":url}}))
    }

    pub fn content(&self, provider: AgentProvider) -> Result<Option<UserContent>, FactoryError> {
        let AgentProvider::Native(kind) = provider else {
            return Ok(None);
        };
        if let Some(url) = self.image_url() {
            return Ok(Some(UserContent::Image(Image {
                data: DocumentSourceKind::Url(url.to_owned()),
                media_type: None,
                detail: None,
                native: None,
            })));
        }
        let data = self
            .data
            .strip_prefix("data:")
            .and_then(|uri| uri.split_once(','))
            .map(|(_, payload)| payload)
            .unwrap_or(&self.data);
        let Ok(bytes) = STANDARD.decode(data) else {
            if kind == WireKind::Anthropic && self.data.starts_with("file-") {
                return Err(FactoryError::new(
                    "The string to be decoded is not correctly encoded.",
                ));
            }
            return Ok(None);
        };
        let source = || DocumentSourceKind::Base64(data.to_owned());
        let content = if self.mime.starts_with("image/") {
            let Some(media_type) = ImageMediaType::sniff(&bytes) else {
                return Ok(None);
            };
            UserContent::Image(Image {
                data: source(),
                media_type: Some(media_type),
                detail: None,
                native: None,
            })
        } else {
            let media_type = match self.mime {
                "application/pdf" if bytes.windows(4).take(1024).any(|w| w == b"%PDF") => {
                    DocumentMediaType::PDF
                }
                "text/plain" if kind == WireKind::Anthropic && !bytes.is_empty() => {
                    DocumentMediaType::TXT
                }
                _ => return Ok(None),
            };
            UserContent::Document(DocumentContent {
                data: DocumentData::File(source()),
                media_type: Some(media_type),
                additional_params: self.name.map(|title| json!({"title":title})),
            })
        };
        Ok(Some(content))
    }
}

fn image_data_uri_mime(part: &Value) -> Option<&str> {
    let data = part
        .get("data")
        .or_else(|| part.get("image"))
        .or_else(|| part.get("url"))?;
    let data = match data.get("type").and_then(Value::as_str) {
        Some("data") => data.get("data")?,
        Some("url") => data.get("url")?,
        _ => data,
    };
    let (metadata, _) = data.as_str()?.strip_prefix("data:")?.split_once(',')?;
    let (mime, encoding) = metadata.rsplit_once(';')?;
    (encoding == "base64" && mime.starts_with("image/")).then_some(mime)
}

fn raw_image_mime(part: &Value) -> Option<&'static str> {
    let value = part.get("data").or_else(|| part.get("image")).or_else(|| part.get("url"))?;
    let value = match value.get("type").and_then(Value::as_str) {
        Some("data") => value.get("data")?,
        Some("url") => value.get("url")?,
        _ => value,
    };
    let data = value.as_str()?;
    let prefix = data.get(..16)?;
    let bytes = STANDARD.decode(prefix).ok()?;
    match ImageMediaType::sniff(&bytes)? {
        ImageMediaType::PNG => Some("image/png"),
        ImageMediaType::JPEG => Some("image/jpeg"),
        ImageMediaType::GIF => Some("image/gif"),
        ImageMediaType::WEBP => Some("image/webp"),
        _ => None,
    }
}

fn inline_data<'a>(value: &'a Value, mime: &str, older_data: bool) -> Result<Cow<'a, str>, String> {
    let data = match value["type"].as_str() {
        Some("text") if value["text"].is_string() => {
            let text = value["text"].as_str().unwrap_or_default();
            return Ok(Cow::Owned(format!(
                "data:{mime};base64,{}",
                STANDARD.encode(text)
            )));
        }
        Some("data") if !value["data"].is_null() => &value["data"],
        Some("url") if value["url"].is_string() => &value["url"],
        Some("reference") => {
            return Err("Provider file references are not supported as message input.".into());
        }
        Some(kind) => return Err(format!("Invalid \"{kind}\" file data in message part.")),
        None => value,
    };
    let data = data
        .as_str()
        .ok_or("Unrecognized file data in message part")?;
    Ok(if older_data {
        Cow::Borrowed(data)
    } else {
        normalize_data(data, mime)
    })
}

fn normalize_data<'a>(data: &'a str, mime: &str) -> Cow<'a, str> {
    if data.is_empty()
        || data.starts_with("file-")
        || !data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b.is_ascii_whitespace() || b"+/-_=".contains(&b))
    {
        Cow::Borrowed(data)
    } else {
        Cow::Owned(format!("data:{mime};base64,{data}"))
    }
}
