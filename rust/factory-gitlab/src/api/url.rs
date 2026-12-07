//! `GitLabApiClient` base-URL validation, in the original's order and wording.

const INVALID_URL: &str = "GitLabApiClient baseUrl must be an absolute HTTP(S) URL.";
const NO_CREDENTIALS: &str =
    "GitLabApiClient baseUrl must not include credentials, query, or fragment.";
const NEEDS_HTTPS: &str =
    "GitLabApiClient baseUrl must use HTTPS unless it targets a loopback host.";

/// Parses with the WHATWG URL parser (the same one `new URL()` uses) and applies
/// the original's scheme, credential/query/fragment and loopback rules.
pub(super) fn validate_base_url(base_url: &str) -> Result<(), &'static str> {
    let parsed = ::url::Url::parse(base_url).map_err(|_| INVALID_URL)?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(INVALID_URL);
    }
    let has_credentials = !parsed.username().is_empty()
        || parsed
            .password()
            .is_some_and(|password| !password.is_empty());
    let has_query = parsed.query().is_some_and(|query| !query.is_empty());
    let has_fragment = parsed
        .fragment()
        .is_some_and(|fragment| !fragment.is_empty());
    if has_credentials || has_query || has_fragment {
        return Err(NO_CREDENTIALS);
    }
    let hostname = parsed
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if parsed.scheme() == "http" && !is_loopback(&hostname) {
        return Err(NEEDS_HTTPS);
    }
    Ok(())
}

/// `localhost`, `::1`, or `127.d{1,3}.d{1,3}.d{1,3}`.
fn is_loopback(hostname: &str) -> bool {
    if hostname == "localhost" || hostname == "::1" {
        return true;
    }
    let parts: Vec<&str> = hostname.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts[1..]
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_ipv4_requires_three_numeric_groups() {
        assert!(is_loopback("127.0.0.1"));
        assert!(!is_loopback("127.0.0"));
        assert!(!is_loopback("127.0.0.1.5"));
        assert!(!is_loopback("127.a.0.1"));
    }
}
