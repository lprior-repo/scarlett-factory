//! Observer attachment filter. Port of `resolveObserverAttachmentMimeType`,
//! `matchObserverMimePattern` and `shouldIncludeObserverAttachment` (`@mastra/memory`
//! `dist/src-CHDmfrJu.js:26899-26968`), and of `resolveAttachmentFilter` (`:28111-28117`).
//!
//! Scope: the config is a string (`"auto"`, `"true"`, `"false"`, or a JSON array of MIME patterns),
//! and data is a string only. The original's `URL`-object data is not modelled.

use serde_json::Value;
use thiserror::Error;

const IMAGE_FILE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "tif", "heic", "heif", "avif",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// `type: "image"`.
    Image,
    /// `type: "file"`.
    File,
    Other,
}

/// An attachment part as the observer filter reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserverFilePart<'a> {
    pub kind: PartKind,
    pub mime_type: Option<&'a str>,
    /// String `data` only; a `data:`, `http:` or `https:` value is inspected for image-ness.
    pub data: Option<&'a str>,
    pub filename: Option<&'a str>,
}

/// The raw `observeAttachments` config value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObserveAttachments {
    /// Resolved per model via `model_supports_attachments`.
    Auto,
    Fixed(AttachmentFilter),
}

/// The resolved filter. `Mimes` with no patterns excludes everything, as `[]` does in the original.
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

/// Parses the config string: `"auto"`, `"true"`, `"false"`, or a JSON array of strings.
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

/// `resolveAttachmentFilter`. `model_supports_attachments` is the answer for the model's router id
/// (`modelSupportsAttachments(routerId)`), or `None` when there is no router id or the answer is
/// unknown. Both resolve to including attachments, as the original's `?? true` does.
pub fn resolve_attachment_filter(
    config: &ObserveAttachments,
    model_supports_attachments: Option<bool>,
) -> AttachmentFilter {
    match config {
        ObserveAttachments::Auto => {
            if model_supports_attachments.unwrap_or(true) {
                AttachmentFilter::All
            } else {
                AttachmentFilter::Nothing
            }
        }
        ObserveAttachments::Fixed(filter) => filter.clone(),
    }
}

/// `getObserverPathExtension`: the lowercased extension of a path, ignoring any `#` fragment and
/// `?` query. The extension must be a non-empty ASCII alphanumeric run after the last dot.
fn path_extension(value: &str) -> Option<String> {
    let without_fragment = value.split('#').next().unwrap_or(value);
    let path = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let (_, extension) = path.rsplit_once('.')?;
    let well_formed =
        !extension.is_empty() && extension.bytes().all(|byte| byte.is_ascii_alphanumeric());
    well_formed.then(|| extension.to_ascii_lowercase())
}

fn has_image_extension(value: &str) -> bool {
    path_extension(value)
        .is_some_and(|extension| IMAGE_FILE_EXTENSIONS.contains(&extension.as_str()))
}

/// `isImageLikeObserverFilePart`: an image MIME type, an image data URL, an http(s) URL or a
/// filename with an image extension. Only file parts qualify.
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

/// `resolveObserverAttachmentMimeType`: the lowercased MIME type, or a wildcard or fallback when absent.
pub fn resolve_mime_type(part: &ObserverFilePart<'_>) -> String {
    if let Some(mime) = part.mime_type.filter(|mime| !mime.is_empty()) {
        return mime.to_lowercase();
    }
    if part.kind == PartKind::Image || is_image_like(part) {
        return "image/*".to_owned();
    }
    "application/octet-stream".to_owned()
}

/// `matchObserverMimePattern`: `*` and `*/*` match all; `type/*` matches a type prefix; otherwise
/// exact match. Blank patterns match nothing.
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

/// `shouldIncludeObserverAttachment`.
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
