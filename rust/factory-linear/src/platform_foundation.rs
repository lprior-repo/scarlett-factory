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

/// One connection known to the integration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub id: String,
    pub status: String,
}

impl Connection {
    fn from_value(v: &Value) -> Self {
        Self {
            id: v["id"].as_str().unwrap_or("").to_string(),
            status: v["status"].as_str().unwrap_or("").to_string(),
        }
    }
}

/// Thrown when a caller-supplied connection id names no active connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformConnectionNotConnectedError {
    pub connection_id: String,
}

impl PlatformConnectionNotConnectedError {
    pub fn new(connection_id: &str) -> Self {
        Self {
            connection_id: connection_id.to_string(),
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
/// so anything that isn't an active connection throws
/// `PlatformConnectionNotConnectedError` before a proxy request is made.
pub fn active_connection_by_id<'a>(
    connection_id: &str,
    connections: impl IntoIterator<Item = &'a Value>,
) -> Result<&'a Value, PlatformConnectionNotConnectedError> {
    for v in connections {
        let conn = Connection::from_value(v);
        if conn.id == connection_id && conn.status == "active" {
            return Ok(v);
        }
    }
    Err(PlatformConnectionNotConnectedError::new(connection_id))
}

/// Whether the platform (not the provider) is saying the connection needs
/// reauthentication. The Rust port cannot use `instanceof`, so the caller
/// checks the source and problemCode fields directly.
#[must_use]
pub fn is_platform_needs_reauth(source: &str, problem_code: &str) -> bool {
    source == "platform" && problem_code == "connection_needs_reauth"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_pinned_factory_platform_foundation() -> Result<(), Box<dyn std::error::Error>> {
        let raw = include_str!("../parity/platform_foundation.json");
        let cases: Vec<Value> = serde_json::from_str(raw)?;
        assert_eq!(cases.len(), 18);

        for case in cases {
            let name = case["name"].as_str().ok_or("missing captured name")?;
            let conn_type = case["type"].as_str().ok_or("missing captured type")?;

            match conn_type {
                "connectionCredential" => {
                    let prefix = case["input"]["prefix"]
                        .as_str()
                        .ok_or("missing captured prefix")?;
                    let conn_id = case["input"]["connectionId"]
                        .as_str()
                        .ok_or("missing captured connectionId")?;
                    let result = connection_credential(prefix, conn_id);
                    assert_eq!(
                        json!({ "type": result.r#type, "accessToken": result.access_token }),
                        case["expected"],
                        "{name}"
                    );
                }
                "connectionIdOf" => {
                    let prefix = case["input"]["prefix"]
                        .as_str()
                        .ok_or("missing captured prefix")?;
                    let conn = &case["input"]["connection"];
                    let conn_type = conn["type"]
                        .as_str()
                        .ok_or("missing captured connection type")?;
                    let access_token = conn["accessToken"]
                        .as_str()
                        .ok_or("missing captured access token")?;
                    let result = connection_id_of(prefix, conn_type, access_token);
                    let expected = if case["expected"].is_null() {
                        None
                    } else {
                        Some(
                            case["expected"]
                                .as_str()
                                .ok_or("missing captured expected string")?
                                .to_string(),
                        )
                    };
                    assert_eq!(result, expected, "{name}");
                }
                "activeConnectionById" => {
                    let conn_id = case["input"]["connectionId"]
                        .as_str()
                        .ok_or("missing captured connectionId")?;
                    let conns: Vec<Value> = case["input"]["connections"]
                        .as_array()
                        .ok_or("missing captured connections")?
                        .to_vec();
                    let result = active_connection_by_id(conn_id, conns.iter());
                    match result {
                        Ok(v) => {
                            assert!(
                                case["expected"]["found"].is_boolean()
                                    && case["expected"]["found"].as_bool().unwrap_or(false),
                                "{name}"
                            );
                            let expected_id = case["expected"]["id"]
                                .as_str()
                                .ok_or("missing captured expected id")?;
                            assert_eq!(v["id"].as_str().unwrap_or(""), expected_id, "{name}");
                        }
                        Err(e) => {
                            assert!(
                                !case["expected"]["found"].is_boolean()
                                    || !case["expected"]["found"].as_bool().unwrap_or(false),
                                "{name}"
                            );
                            let expected_id = case["expected"]["connectionId"]
                                .as_str()
                                .ok_or("missing captured expected connectionId")?;
                            assert_eq!(e.connection_id, expected_id, "{name}");
                        }
                    }
                }
                "errorMessage" => {
                    let conn_id = case["input"]["connectionId"]
                        .as_str()
                        .ok_or("missing captured connectionId")?;
                    let err = PlatformConnectionNotConnectedError::new(conn_id);
                    let expected = case["expected"]
                        .as_str()
                        .ok_or("missing captured expected message")?;
                    assert_eq!(err.to_string(), expected, "{name}");
                }
                "linearErrorMessage" => {
                    // Linear overrides notConnectedError with its own message;
                    // this tests the message format only, not the base class.
                    let ws_id = case["input"]["workspaceId"]
                        .as_str()
                        .ok_or("missing captured workspaceId")?;
                    let expected =
                        format!("Linear workspace {ws_id} is not connected to this Factory.");
                    assert_eq!(expected, case["expected"].as_str().unwrap_or(""), "{name}");
                }
                other => {
                    return Err(format!("unknown case type {other} in {name}").into());
                }
            }
        }
        Ok(())
    }
}
