//! Platform intake foundation: credential naming, connection resolution,
//! and the shared not-connected error. Port of `integrations/platform/foundation/intake.ts`
//! and the error types of `integrations/platform/foundation/connect-binding.ts`.

use serde_json::{Value, json};

/// An intake connection credential that names a Platform connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionCredential {
    pub r#type: String,
    pub access_token: String,
}

impl From<ConnectionCredential> for Value {
    fn from(cc: ConnectionCredential) -> Value {
        json!({ "type": cc.r#type, "accessToken": cc.access_token })
    }
}

/// The message, status and problem metadata an error carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorFields {
    pub message: String,
    pub status: Option<u16>,
    pub source: Option<String>,
    pub problem_code: Option<String>,
}

/// A `MastraConnectError`: the typed Connect client error, with its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub code: String,
    pub fields: ErrorFields,
}

/// A value the Connect client threw. Only `Connect` is a `MastraConnectError`
/// instance; plain objects and `Error` instances are `Untyped`, even when their
/// fields match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThrownError {
    Connect(ConnectError),
    Untyped(ErrorFields),
}

/// Thrown when the platform reports that a connection needs reconnecting.
/// `status` is always 401 so callers that map HTTP-ish errors treat it as
/// "not connected"; the typed platform error is kept as `cause`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformConnectionNotConnectedError {
    pub connection_id: String,
    pub cause: Option<ConnectError>,
}

impl PlatformConnectionNotConnectedError {
    pub const STATUS: u16 = 401;

    pub fn new(connection_id: &str, cause: Option<ConnectError>) -> Self {
        Self {
            connection_id: connection_id.to_string(),
            cause,
        }
    }
}

impl std::fmt::Display for PlatformConnectionNotConnectedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Connection {} needs to be reconnected in Mastra Platform.",
            self.connection_id
        )
    }
}

impl std::error::Error for PlatformConnectionNotConnectedError {}

/// A provider's own not-connected error, built by its `notConnectedError` hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderNotConnectedError {
    pub message: String,
    pub status: u16,
}

/// Linear's not-connected error for a workspace id.
#[must_use]
pub fn linear_not_connected_error(workspace_id: &str) -> ProviderNotConnectedError {
    ProviderNotConnectedError {
        message: format!("Linear workspace {workspace_id} is not connected to this Factory."),
        status: 401,
    }
}

/// The Platform connection id an intake credential names, or null.
#[must_use]
pub fn connection_credential(prefix: &str, connection_id: &str) -> ConnectionCredential {
    ConnectionCredential {
        r#type: "oauth".to_string(),
        access_token: format!("{prefix}{connection_id}"),
    }
}

/// The Platform connection id an intake connection names, or null when it
/// does not match the prefix.
#[must_use]
pub fn connection_id_of(prefix: &str, conn_type: &str, access_token: &str) -> Option<String> {
    if conn_type != "oauth" {
        return None;
    }
    let token = access_token;
    if !token.starts_with(prefix) {
        return None;
    }
    let id = &token[prefix.len()..];
    if id.is_empty() {
        return None;
    }
    Some(id.to_string())
}

/// The active connection with this id. A caller-supplied id is only a claim,
/// so anything that isn't an active connection fails with the provider's own
/// `not_connected` error before a proxy request is made. A connection without
/// an `id` never matches.
pub fn active_connection_by_id<'a, E>(
    connection_id: &str,
    connections: impl IntoIterator<Item = &'a Value>,
    not_connected: impl FnOnce(&str) -> E,
) -> Result<&'a Value, E> {
    connections
        .into_iter()
        .find(|v| v["id"].as_str() == Some(connection_id) && v["status"].as_str() == Some("active"))
        .ok_or_else(|| not_connected(connection_id))
}

/// Whether a typed error is the platform (not the provider) saying the
/// connection needs reauthentication.
fn is_platform_reauth(error: &ConnectError) -> bool {
    error.fields.source.as_deref() == Some("platform")
        && error.fields.problem_code.as_deref() == Some("connection_needs_reauth")
}

/// Whether a thrown value is the platform saying the connection needs
/// reauthentication. Plain objects and `Error` instances never qualify.
#[must_use]
pub fn is_platform_needs_reauth(error: &ThrownError) -> bool {
    match error {
        ThrownError::Connect(c) => is_platform_reauth(c),
        ThrownError::Untyped(_) => false,
    }
}

/// What the proxy throws for a failed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyFailure {
    NotConnected(PlatformConnectionNotConnectedError),
    Passthrough(ThrownError),
}

/// A platform reauth report becomes `PlatformConnectionNotConnectedError`,
/// keeping the typed error as its cause; every other error passes through.
#[must_use]
pub fn map_platform_error(connection_id: &str, error: ThrownError) -> ProxyFailure {
    match error {
        ThrownError::Connect(c) if is_platform_reauth(&c) => ProxyFailure::NotConnected(
            PlatformConnectionNotConnectedError::new(connection_id, Some(c)),
        ),
        other => ProxyFailure::Passthrough(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
        v[key]
            .as_str()
            .ok_or_else(|| format!("missing captured {key}"))
    }

    fn fields_from(spec: &Value) -> Result<ErrorFields, String> {
        Ok(ErrorFields {
            message: text(spec, "message")?.to_string(),
            status: spec["status"].as_u64().and_then(|s| u16::try_from(s).ok()),
            source: spec["source"].as_str().map(str::to_string),
            problem_code: spec["problemCode"].as_str().map(str::to_string),
        })
    }

    fn thrown_from(spec: &Value) -> Result<ThrownError, String> {
        let fields = fields_from(spec)?;
        match spec["kind"].as_str() {
            Some("mastra") => Ok(ThrownError::Connect(ConnectError {
                code: text(spec, "code")?.to_string(),
                fields,
            })),
            _ => Ok(ThrownError::Untyped(fields)),
        }
    }

    fn cause_json(cause: Option<&ConnectError>) -> Value {
        match cause {
            None => Value::Null,
            Some(c) => json!({
                "kind": "mastra",
                "code": c.code,
                "message": c.fields.message,
                "status": c.fields.status,
                "source": c.fields.source,
                "problemCode": c.fields.problem_code,
            }),
        }
    }

    fn check_credential(name: &str, case: &Value) -> R {
        let input = &case["input"];
        let cc = connection_credential(text(input, "prefix")?, text(input, "connectionId")?);
        assert_eq!(Value::from(cc), case["expected"], "{name}");
        Ok(())
    }

    fn check_id_of(name: &str, case: &Value) -> R {
        let input = &case["input"];
        let conn = &input["connection"];
        let result = connection_id_of(
            text(input, "prefix")?,
            text(conn, "type")?,
            text(conn, "accessToken")?,
        );
        let expected = case["expected"].as_str().map(str::to_string);
        assert_eq!(result, expected, "{name}");
        Ok(())
    }

    fn check_lookup(name: &str, case: &Value) -> R {
        let conn_id = text(&case["input"], "connectionId")?;
        let conns = case["input"]["connections"]
            .as_array()
            .ok_or("missing captured connections")?;
        let expected = &case["expected"];
        match active_connection_by_id(conn_id, conns, linear_not_connected_error) {
            Ok(v) => assert_eq!(
                *expected,
                json!({ "found": true, "id": v["id"].clone() }),
                "{name}"
            ),
            Err(e) => {
                assert_eq!(expected["found"], json!(false), "{name}");
                assert_eq!(expected["error"]["message"], json!(e.message), "{name}");
                assert_eq!(expected["error"]["status"], json!(e.status), "{name}");
            }
        }
        Ok(())
    }

    fn check_error_message(name: &str, case: &Value) -> R {
        let conn_id = text(&case["input"], "connectionId")?;
        let err = PlatformConnectionNotConnectedError::new(conn_id, None);
        check_not_connected(name, &case["expected"], &err);
        Ok(())
    }

    fn check_provider_error(name: &str, case: &Value) -> R {
        let ws_id = text(&case["input"], "connectionId")?;
        let err = linear_not_connected_error(ws_id);
        assert_eq!(
            json!({ "message": err.message, "status": err.status }),
            case["expected"],
            "{name}"
        );
        Ok(())
    }

    fn check_reauth(name: &str, case: &Value) -> R {
        let error = thrown_from(&case["input"]["error"])?;
        let expected = case["expected"].as_bool().ok_or("missing captured bool")?;
        assert_eq!(is_platform_needs_reauth(&error), expected, "{name}");
        Ok(())
    }

    fn check_not_connected(name: &str, expected: &Value, e: &PlatformConnectionNotConnectedError) {
        assert_eq!(expected["message"], json!(e.to_string()), "{name}");
        assert_eq!(
            expected["status"],
            json!(PlatformConnectionNotConnectedError::STATUS),
            "{name}"
        );
        assert_eq!(expected["connectionId"], json!(e.connection_id), "{name}");
        assert_eq!(expected["cause"], cause_json(e.cause.as_ref()), "{name}");
    }

    fn check_proxy(name: &str, case: &Value) -> R {
        let conn_id = text(&case["input"], "connectionId")?;
        let input_error = thrown_from(&case["input"]["error"])?;
        let expected = &case["expected"];
        match map_platform_error(conn_id, input_error.clone()) {
            ProxyFailure::Passthrough(e) => {
                assert_eq!(expected["outcome"], json!("passthrough"), "{name}");
                assert_eq!(e, input_error, "{name}");
            }
            ProxyFailure::NotConnected(e) => {
                assert_eq!(expected["outcome"], json!("notConnected"), "{name}");
                check_not_connected(name, expected, &e);
            }
        }
        Ok(())
    }

    fn check_case(case: &Value) -> R {
        let name = text(case, "name")?;
        match text(case, "type")? {
            "connectionCredential" => check_credential(name, case),
            "connectionIdOf" => check_id_of(name, case),
            "activeConnectionById" => check_lookup(name, case),
            "errorMessage" => check_error_message(name, case),
            "providerNotConnectedError" => check_provider_error(name, case),
            "isPlatformNeedsReauth" => check_reauth(name, case),
            "proxyError" => check_proxy(name, case),
            other => Err(format!("unknown case type {other} in {name}").into()),
        }
    }

    #[test]
    fn matches_pinned_factory_platform_foundation() -> R {
        let raw = include_str!("../parity/platform_foundation.json");
        let cases: Vec<Value> = serde_json::from_str(raw)?;
        assert_eq!(cases.len(), 39);
        for case in &cases {
            check_case(case)?;
        }
        Ok(())
    }
}
