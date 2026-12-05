use url::{Position, Url};

/// JavaScript `URL.host` includes a non-default port, but never credentials.
pub(super) fn host(url: &Url) -> &str {
    &url[Position::BeforeHost..Position::AfterPort]
}
