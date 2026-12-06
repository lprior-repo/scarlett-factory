//! Shipped Factory custom-provider save input and persisted-secret rules.

use reqwest::Url;
use serde::Serialize;
use serde_json::{Value, json};

const MAX_HEADERS: usize = 20;
const MAX_HEADER_VALUE: usize = 4096;
const CLIENT_HEADERS: [&str; 11] = [
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "expect",
    "te",
    "trailer",
    "proxy-connection",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AuthScheme {
    Bearer,
    ApiKey,
}

impl AuthScheme {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "bearer" => Some(Self::Bearer),
            "x-api-key" => Some(Self::ApiKey),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Bearer => "bearer",
            Self::ApiKey => "x-api-key",
        }
    }

    pub(super) fn header(self) -> &'static str {
        match self {
            Self::Bearer => "authorization",
            Self::ApiKey => "x-api-key",
        }
    }
}

pub(super) enum InputError {
    Field(&'static str),
    Header(String),
}

impl InputError {
    pub(super) fn body(self) -> Value {
        match self {
            Self::Field(message) => json!({"error": message}),
            Self::Header(message) => json!({"error": "header_refused", "message": message}),
        }
    }
}

pub(super) struct Draft<'a> {
    pub(super) id: String,
    pub(super) name: &'a str,
    pub(super) connection: ConnectionDraft<'a>,
    pub(super) models: Vec<&'a str>,
    pub(super) previous_id: Option<&'a str>,
    pub(super) personal: bool,
    pub(super) check: bool,
}

pub(super) fn parse(body: &Value) -> Result<Draft<'_>, InputError> {
    use InputError::Field;
    if !body.is_object() && !body.is_array() {
        return Err(Field("Invalid JSON body"));
    }
    let name = text(body.get("name")).ok_or(Field("Missing required field: name"))?;
    let url = text(body.get("url")).ok_or(Field("Missing required field: url"))?;
    let connection = ConnectionDraft::parse(url, body)?;
    let check = match body.get("check") {
        Some(value) => value
            .as_bool()
            .ok_or(Field("check must be true or false"))?,
        None => false,
    };
    Ok(Draft {
        id: provider_id(name),
        name,
        connection,
        check,
        models: body
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|value| text(Some(value)))
            .collect(),
        previous_id: body
            .get("previousId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty()),
        personal: body.get("scope").and_then(Value::as_str) != Some("org"),
    })
}

pub(super) struct ConnectionDraft<'a> {
    pub(super) url: &'a str,
    pub(super) api_key: Option<&'a str>,
    endpoint: Option<Url>,
    auth: Option<AuthScheme>,
    headers: Option<&'a [Value]>,
}

impl<'a> ConnectionDraft<'a> {
    fn parse(url: &'a str, body: &'a Value) -> Result<Self, InputError> {
        use InputError::Field;
        let endpoint = Url::parse(url).map_err(|_| Field("url must be a valid URL"))?;
        if !matches!(endpoint.scheme(), "http" | "https") {
            return Err(Field("url must be an http(s) URL"));
        }
        refuse_query(url)?;
        let auth = body.get("authScheme").map(parse_auth).transpose()?;
        let headers = body
            .get("headers")
            .map(|v| parse_headers(v, auth))
            .transpose()?;
        Ok(Self {
            url,
            api_key: text(body.get("apiKey")),
            endpoint: Some(endpoint),
            auth,
            headers,
        })
    }

    pub(super) fn stored(url: &'a str) -> Result<Self, InputError> {
        refuse_query(url)?;
        Ok(Self {
            url,
            api_key: None,
            endpoint: Url::parse(url).ok(),
            auth: None,
            headers: None,
        })
    }
}

fn refuse_query(url: &str) -> Result<(), InputError> {
    if url.contains(['?', '#']) {
        return Err(InputError::Field(
            "url must not have a query string or fragment",
        ));
    }
    Ok(())
}

pub(super) struct CheckRequest<'a> {
    pub(super) connection: Option<ConnectionDraft<'a>>,
    pub(super) previous_id: Option<&'a str>,
    pub(super) personal: bool,
    pub(super) model: Option<&'a str>,
}

pub(super) fn parse_check(body: &Value) -> Result<CheckRequest<'_>, InputError> {
    use InputError::Field;
    if !body.is_object() && !body.is_array() {
        return Err(Field("Invalid JSON body"));
    }
    let previous_id = body
        .get("previousId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    if body.get("model").is_some_and(|model| !model.is_string()) {
        return Err(Field("model must be a string"));
    }
    let connection = if let Some(url) = body.get("url") {
        let url = text(Some(url)).ok_or(Field("Missing required field: url"))?;
        Some(ConnectionDraft::parse(url, body)?)
    } else {
        if previous_id.is_none() {
            return Err(Field("Missing required field: url or previousId"));
        }
        None
    };
    Ok(CheckRequest {
        connection,
        previous_id,
        personal: body.get("scope").and_then(Value::as_str) != Some("org"),
        model: text(body.get("model")),
    })
}

fn parse_auth(value: &Value) -> Result<AuthScheme, InputError> {
    value
        .as_str()
        .and_then(AuthScheme::parse)
        .ok_or(InputError::Field(
            "authScheme must be \"bearer\" or \"x-api-key\"",
        ))
}

fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn js_trim(raw: &str) -> &str {
    raw.trim_matches(js_whitespace)
}

pub(super) fn js_whitespace(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn provider_id(name: &str) -> String {
    let mut id = String::new();
    let mut separator = false;
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            if separator {
                id.push('-');
                separator = false;
            }
            id.push(character);
        } else {
            separator = !id.is_empty();
        }
    }
    if id.is_empty() {
        "provider".to_owned()
    } else {
        id
    }
}

fn parse_headers(value: &Value, auth: Option<AuthScheme>) -> Result<&[Value], InputError> {
    let entries = value
        .as_array()
        .ok_or_else(|| InputError::Header("Custom headers must be a list.".into()))?;
    if entries.len() > MAX_HEADERS {
        return Err(InputError::Header(format!(
            "A provider can send at most {MAX_HEADERS} custom headers."
        )));
    }
    let validate = |scheme| validate_headers(entries.iter().map(HeaderInput::from), scheme);
    if let Some(auth) = auth {
        validate(auth).map_err(InputError::Header)?;
    } else if validate(AuthScheme::Bearer).is_err() {
        validate(AuthScheme::ApiKey).map_err(InputError::Header)?;
    }
    if let Some(entry) = entries
        .iter()
        .find(|v| v.get("secret").is_some_and(|s| !s.is_boolean()))
    {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(js_trim)
            .unwrap_or_default();
        return Err(InputError::Header(format!(
            "The secret flag of the {name} header must be true or false."
        )));
    }
    Ok(entries)
}

struct HeaderInput<'a> {
    object: bool,
    name: Option<&'a str>,
    value: Option<Option<&'a str>>,
}

impl<'a> From<&'a Value> for HeaderInput<'a> {
    fn from(entry: &'a Value) -> Self {
        Self {
            object: entry.is_object() || entry.is_array(),
            name: entry.get("name").and_then(Value::as_str).map(js_trim),
            value: entry.get("value").map(|value| value.as_str().map(js_trim)),
        }
    }
}

fn validate_headers<'a>(
    headers: impl ExactSizeIterator<Item = HeaderInput<'a>>,
    auth: AuthScheme,
) -> Result<(), String> {
    if headers.len() > MAX_HEADERS {
        return Err(format!(
            "A provider can send at most {MAX_HEADERS} custom headers."
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(headers.len());
    for header in headers {
        if !header.object {
            return Err("Each custom header needs a name and a value.".to_owned());
        }
        let name = header.name.ok_or("Each custom header name must be text.")?;
        if !valid_header_name(name) {
            return Err(format!(
                "\"{}\" is not a valid header name.",
                quoted_name(name)
            ));
        }
        if CLIENT_HEADERS
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
        {
            return Err(format!(
                "The {name} header is set by the HTTP client and cannot be sent as a custom header."
            ));
        }
        if name.eq_ignore_ascii_case(auth.header()) {
            return Err(format!(
                "The {name} header carries the API key for this auth scheme and cannot be sent as a custom header."
            ));
        }
        if seen
            .iter()
            .any(|previous| name.eq_ignore_ascii_case(previous))
        {
            return Err(format!("The {name} header is listed more than once."));
        }
        seen.push(name);
        if let Some(value) = header.value {
            validate_header_value(name, value)?;
        }
    }
    Ok(())
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn quoted_name(name: &str) -> String {
    let mut units = 0;
    let mut display = String::new();
    for character in name.chars() {
        units += character.len_utf16();
        if units > 100 {
            display.push_str("...");
            break;
        }
        display.push(if character.is_control() {
            ' '
        } else {
            character
        });
    }
    display
}

fn validate_header_value(name: &str, value: Option<&str>) -> Result<(), String> {
    let value = value.ok_or_else(|| format!("The {name} header value must be text."))?;
    let problem = if js_trim(value).is_empty() {
        "has no value.".to_owned()
    } else if value.encode_utf16().take(MAX_HEADER_VALUE + 1).count() > MAX_HEADER_VALUE {
        format!("is longer than {MAX_HEADER_VALUE} characters.")
    } else if value.contains(['\r', '\n']) {
        "cannot contain a line break.".into()
    } else if !value
        .chars()
        .all(|c| matches!(c, '\t' | ' '..='~' | '\u{a0}'..='\u{ff}'))
    {
        "can only hold printable characters up to U+00FF.".into()
    } else {
        return Ok(());
    };
    let subject = if problem == "has no value." {
        "header"
    } else {
        "header value"
    };
    Err(format!("The {name} {subject} {problem}"))
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
pub(super) struct Header<'a> {
    pub(super) name: &'a str,
    pub(super) value: &'a str,
    pub(super) secret: bool,
}

pub(super) struct Saved<'a> {
    pub(super) url: &'a str,
    pub(super) api_key: Option<&'a str>,
    pub(super) auth: Option<AuthScheme>,
    pub(super) headers: Vec<Header<'a>>,
}

pub(super) struct Resolved<'a> {
    pub(super) api_key: Option<&'a str>,
    pub(super) auth: Option<AuthScheme>,
    pub(super) headers: Vec<Header<'a>>,
    pub(super) keep_check: bool,
}

pub(super) enum Refusal {
    NameTaken,
    Changed,
    NotFound,
    KeyRequired,
    HeaderValueRequired,
    Header(String),
}

impl Refusal {
    pub(super) fn body(self) -> (axum::http::StatusCode, Value) {
        use axum::http::StatusCode as Status;
        let (status, code, message) = match &self {
            Self::NameTaken => (
                Status::CONFLICT,
                "provider_name_taken",
                "A provider with this name already exists here. Choose another name.",
            ),
            Self::Changed => (
                Status::CONFLICT,
                "custom_provider_changed",
                "This provider changed while it was being tested. Try again.",
            ),
            Self::NotFound => (
                Status::NOT_FOUND,
                "custom_provider_not_found",
                "This provider no longer exists.",
            ),
            Self::KeyRequired => (
                Status::BAD_REQUEST,
                "api_key_required",
                "Enter the API key again: the saved key is only kept while the URL stays on the same host.",
            ),
            Self::HeaderValueRequired => (
                Status::BAD_REQUEST,
                "header_value_required",
                "Enter a value for each header: a saved value is only kept for a header of the same name, and a secret one only while it stays secret and the URL keeps the same scheme, host and port.",
            ),
            Self::Header(problem) => (Status::BAD_REQUEST, "header_refused", problem.as_str()),
        };
        (status, json!({"error": code, "message": message}))
    }
}

impl ConnectionDraft<'_> {
    pub(super) fn resolve<'a>(
        &'a self,
        saved: Option<&'a Saved<'a>>,
    ) -> Result<Resolved<'a>, Refusal> {
        let same_origin = saved
            .and_then(|row| Url::parse(row.url).ok())
            .zip(self.endpoint.as_ref())
            .is_some_and(|(prior, next)| prior.origin() == next.origin());
        let saved_key = saved.and_then(|row| row.api_key);
        if self.api_key.is_none() && saved_key.is_some_and(|key| !key.is_empty()) && !same_origin {
            return Err(Refusal::KeyRequired);
        }
        let auth = self.auth.or_else(|| saved.and_then(|row| row.auth));
        let kept = saved.map_or(&[][..], |row| row.headers.as_slice());
        let headers = resolve_headers(self.headers, kept, same_origin)?;
        let scheme = auth.unwrap_or(AuthScheme::Bearer);
        validate_headers(
            headers.iter().map(|header| HeaderInput {
                object: true,
                name: Some(header.name),
                value: Some(Some(header.value)),
            }),
            scheme,
        )
        .map_err(Refusal::Header)?;
        let keep_check = saved.is_some_and(|row| {
            row.url == self.url
                && row.api_key == self.api_key.or(saved_key)
                && row.auth.unwrap_or(AuthScheme::Bearer) == scheme
                && row.headers == headers
        });
        Ok(Resolved {
            api_key: self.api_key.or(saved_key),
            auth,
            headers,
            keep_check,
        })
    }
}

fn resolve_headers<'a>(
    draft: Option<&'a [Value]>,
    kept: &[Header<'a>],
    same_origin: bool,
) -> Result<Vec<Header<'a>>, Refusal> {
    let Some(draft) = draft else {
        return if !same_origin && kept.iter().any(|header| header.secret) {
            Err(Refusal::HeaderValueRequired)
        } else {
            Ok(kept.to_vec())
        };
    };
    draft
        .iter()
        .map(|entry| {
            let input = HeaderInput::from(entry);
            let name = input.name.ok_or(Refusal::HeaderValueRequired)?;
            let previous = kept.iter().find(|old| old.name.eq_ignore_ascii_case(name));
            let secret = entry
                .get("secret")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| previous.is_none_or(|header| header.secret));
            let value = input
                .value
                .flatten()
                .or_else(|| {
                    previous
                        .filter(|old| !old.secret || (secret && same_origin))
                        .map(|old| old.value)
                })
                .ok_or(Refusal::HeaderValueRequired)?;
            Ok(Header {
                name,
                value,
                secret,
            })
        })
        .collect()
}
