use url::{Position, Url};

pub(super) fn host(url: &Url) -> &str {
    match url.get(Position::BeforeHost..Position::AfterPort) {
        Some(host) => host,
        None => "",
    }
}
