use serde_json::{Value, json};
use url::Url;

use super::VcError;
use scarlett_core::reconcile::config::js_trim;

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn bad_request(message: &str) -> VcError {
    VcError::with_status(400, message)
}

pub fn positive_integer(value: &Value) -> Option<u64> {
    let parsed = match value {
        Value::String(text) => {
            if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            match text.parse::<u64>() {
                Ok(parsed) => parsed,
                Err(_) => return None,
            }
        }
        Value::Number(number) => {
            let float = number.as_f64()?;
            if float.fract() != 0.0 || float < 0.0 {
                return None;
            }
            float as u64
        }
        _ => return None,
    };
    (parsed > 0 && parsed <= MAX_SAFE_INTEGER).then_some(parsed)
}

pub fn page_cursor(cursor: Option<&Value>) -> Result<i64, VcError> {
    let Some(cursor) = cursor else {
        return Ok(1);
    };
    let page = positive_integer(cursor)
        .ok_or_else(|| bad_request("GitLab cursor must be a positive page number."))?;
    match i64::try_from(page) {
        Ok(page) => Ok(page),
        Err(_) => Err(bad_request("GitLab cursor must be a positive page number.")),
    }
}

pub fn parse_connection(value: Option<&Value>) -> Option<Value> {
    let connection = value?.as_object()?;
    match connection.get("type").and_then(Value::as_str) {
        Some("oauth") => {
            let token = connection
                .get("accessToken")?
                .as_str()
                .filter(|token| !token.is_empty())?;
            Some(json!({ "type": "oauth", "accessToken": token }))
        }
        Some("app-installation") => {
            let id = connection.get("installationId")?.as_f64()?;
            let whole = id.fract() == 0.0 && id > 0.0 && id <= MAX_SAFE_INTEGER as f64;
            whole.then(|| json!({ "type": "app-installation", "installationId": id as u64 }))
        }
        _ => None,
    }
}

fn host_and_port(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

pub fn normalize_host(value: &str) -> Result<String, VcError> {
    let host = js_trim(value);
    let invalid = || bad_request("GitLab host is invalid.");
    if host.is_empty() || host.contains('/') || host.contains('@') {
        return Err(invalid());
    }
    let parsed = Url::parse(&format!("https://{host}")).map_err(|_| invalid())?;
    if host_and_port(&parsed).as_deref() != Some(host) {
        return Err(invalid());
    }
    Ok(host.to_string())
}

pub fn normalize_slug(value: &str) -> Result<String, VcError> {
    let slug = value.trim_matches('/');
    let safe_segment = |segment: &str| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    };
    if slug.is_empty() || !slug.split('/').all(safe_segment) {
        return Err(bad_request("GitLab repository slug is invalid."));
    }
    Ok(slug.to_string())
}

fn is_loopback_v4(host: &str) -> bool {
    let octets: Vec<&str> = host.split('.').collect();
    octets.len() == 4
        && octets.first() == Some(&"127")
        && octets.get(1..).is_some_and(|octets| {
            octets.iter().all(|octet| {
                (1..=3).contains(&octet.len()) && octet.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "[::1]" || is_loopback_v4(host)
}

pub fn web_base_url(host: &str, web_base_url: Option<&str>) -> Result<String, VcError> {
    let host = normalize_host(host)?;
    let Some(raw) = web_base_url.filter(|raw| !raw.is_empty()) else {
        return Ok(format!("https://{host}"));
    };
    let invalid = || bad_request("GitLab web base URL is invalid.");
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let scheme_ok = url.scheme() == "https"
        || (url.scheme() == "http" && url.host_str().is_some_and(is_loopback));
    let has_credentials =
        !url.username().is_empty() || url.password().is_some_and(|password| !password.is_empty());
    let has_query_or_fragment =
        url.query().is_some_and(|q| !q.is_empty()) || url.fragment().is_some_and(|f| !f.is_empty());
    if host_and_port(&url).as_deref() != Some(host.as_str())
        || !scheme_ok
        || has_credentials
        || has_query_or_fragment
    {
        return Err(invalid());
    }
    let authority = match host_and_port(&url) {
        Some(authority) => authority,
        None => String::new(),
    };
    Ok(format!(
        "{}://{authority}{}",
        url.scheme(),
        url.path().trim_end_matches('/')
    ))
}

pub fn assert_same_instance(
    linked_host: Option<&str>,
    connection_host: &str,
) -> Result<(), VcError> {
    let Some(linked) = linked_host else {
        return Ok(());
    };
    let linked = normalize_host(linked)?;
    let current = normalize_host(connection_host)?;
    if linked == current {
        return Ok(());
    }
    Err(VcError::with_status(
        409,
        format!(
            "This repository was linked on {linked}, but its GitLab connection now points at {current}. Link it again from the new instance."
        ),
    ))
}
