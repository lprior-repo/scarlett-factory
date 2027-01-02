use axum::http::HeaderMap;
use axum::http::header::HOST;
use url::Url;

/// The origin this server may write into redirects and absolute links.
///
/// Request headers are chosen by the client, so only `SCARLETT_PUBLIC_URL` or a
/// loopback `Host` counts. `None` means the caller must stay origin-relative.
pub(super) fn trusted_origin(headers: &HeaderMap) -> Option<String> {
    let configured = crate::launch_environment::var("SCARLETT_PUBLIC_URL");
    trusted_origin_from(configured.as_deref(), headers)
}

fn trusted_origin_from(configured: Option<&str>, headers: &HeaderMap) -> Option<String> {
    let configured = configured
        .and_then(|value| Url::parse(value.trim()).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"));
    if let Some(url) = configured {
        return Some(url.origin().ascii_serialization());
    }
    let mut hosts = headers.get_all(HOST).iter();
    let host = hosts.next()?.to_str().ok()?;
    if hosts.next().is_some() || host.contains(['@', '/', '\\', '?', '#']) {
        return None;
    }
    let url = Url::parse(&format!("http://{host}")).ok()?;
    url.host_str()
        .is_some_and(crate::loopback)
        .then(|| url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(hosts: &[&'static str]) -> HeaderMap {
        hosts
            .iter()
            .map(|host| (HOST, axum::http::HeaderValue::from_static(host)))
            .collect()
    }

    #[test]
    fn only_a_configured_origin_or_a_loopback_host_is_trusted() {
        let public = Some("https://scarlett.example.com/");
        for (configured, hosts, expected) in [
            (
                public,
                vec!["evil.example"],
                Some("https://scarlett.example.com"),
            ),
            (public, vec![], Some("https://scarlett.example.com")),
            (None, vec!["localhost:4188"], Some("http://localhost:4188")),
            (None, vec!["127.0.0.1"], Some("http://127.0.0.1")),
            (None, vec!["[::1]:4188"], Some("http://[::1]:4188")),
            (
                Some("ftp://files.example"),
                vec!["localhost"],
                Some("http://localhost"),
            ),
            (None, vec!["evil.example"], None),
            (None, vec!["localhost@evil.example"], None),
            (None, vec!["localhost/@evil.example"], None),
            (None, vec!["localhost", "evil.example"], None),
            (None, vec![], None),
        ] {
            assert_eq!(
                trusted_origin_from(configured, &headers(&hosts)).as_deref(),
                expected,
                "{configured:?} {hosts:?}"
            );
        }
    }
}
