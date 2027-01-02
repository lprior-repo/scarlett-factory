use serde_json::Value;
use thiserror::Error;

const IMAGE_FILE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "tif", "heic", "heif", "avif",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    Image,
    File,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserverFilePart<'a> {
    pub kind: PartKind,
    pub mime_type: Option<&'a str>,
    pub data: Option<&'a str>,
    pub filename: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObserveAttachments {
    Auto,
    Fixed(AttachmentFilter),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentFilter {
    All,
    Nothing,
    Mimes(Vec<String>),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AttachmentConfigError {
    #[error(
        "observeAttachments must be \"auto\", \"true\", \"false\" or a JSON array of MIME patterns: {0}"
    )]
    Invalid(String),
}

pub fn parse_observe_attachments(raw: &str) -> Result<ObserveAttachments, AttachmentConfigError> {
    match raw {
        "auto" => Ok(ObserveAttachments::Auto),
        "true" => Ok(ObserveAttachments::Fixed(AttachmentFilter::All)),
        "false" => Ok(ObserveAttachments::Fixed(AttachmentFilter::Nothing)),
        other => match serde_json::from_str::<Value>(other) {
            Ok(Value::Array(items)) => items
                .into_iter()
                .map(|item| match item {
                    Value::String(pattern) => Ok(pattern),
                    _ => Err(AttachmentConfigError::Invalid(other.to_owned())),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(|patterns| ObserveAttachments::Fixed(AttachmentFilter::Mimes(patterns))),
            _ => Err(AttachmentConfigError::Invalid(other.to_owned())),
        },
    }
}

pub fn resolve_attachment_filter(
    config: &ObserveAttachments,
    model_supports_attachments: Option<bool>,
) -> AttachmentFilter {
    match config {
        ObserveAttachments::Auto => match model_supports_attachments {
            Some(false) => AttachmentFilter::Nothing,
            Some(true) | None => AttachmentFilter::All,
        },
        ObserveAttachments::Fixed(filter) => filter.clone(),
    }
}

fn path_extension(value: &str) -> Option<String> {
    let without_fragment = match value.split_once('#') {
        Some((head, _)) => head,
        None => value,
    };
    let path = match without_fragment.split_once('?') {
        Some((head, _)) => head,
        None => without_fragment,
    };
    let (_, extension) = path.rsplit_once('.')?;
    let well_formed =
        !extension.is_empty() && extension.bytes().all(|byte| byte.is_ascii_alphanumeric());
    well_formed.then(|| extension.to_ascii_lowercase())
}

fn has_image_extension(value: &str) -> bool {
    path_extension(value)
        .is_some_and(|extension| IMAGE_FILE_EXTENSIONS.contains(&extension.as_str()))
}

pub fn is_image_like(part: &ObserverFilePart<'_>) -> bool {
    if part.kind != PartKind::File {
        return false;
    }
    if part
        .mime_type
        .is_some_and(|mime| mime.to_lowercase().starts_with("image/"))
    {
        return true;
    }
    if let Some(data) = part.data {
        if data.starts_with("data:image/") {
            return true;
        }
        if let Ok(url) = url::Url::parse(data)
            && matches!(url.scheme(), "http" | "https")
            && has_image_extension(url.path())
        {
            return true;
        }
    }
    part.filename.is_some_and(has_image_extension)
}

pub fn resolve_mime_type(part: &ObserverFilePart<'_>) -> String {
    if let Some(mime) = part.mime_type.filter(|mime| !mime.is_empty()) {
        return mime.to_lowercase();
    }
    if part.kind == PartKind::Image || is_image_like(part) {
        return "image/*".to_owned();
    }
    "application/octet-stream".to_owned()
}

fn matches_pattern(mime_type: &str, pattern: &str) -> bool {
    let normalized = pattern.trim().to_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if normalized == "*" || normalized == "*/*" {
        return true;
    }
    if let Some(prefix) = normalized
        .strip_suffix('*')
        .filter(|prefix| prefix.ends_with('/'))
    {
        return mime_type.starts_with(prefix);
    }
    mime_type == normalized
}

pub fn should_include_attachment(part: &ObserverFilePart<'_>, filter: &AttachmentFilter) -> bool {
    match filter {
        AttachmentFilter::All => true,
        AttachmentFilter::Nothing => false,
        AttachmentFilter::Mimes(patterns) => {
            let mime_type = resolve_mime_type(part);
            patterns
                .iter()
                .any(|pattern| matches_pattern(&mime_type, pattern))
        }
    }
}
