//! Native catalogs and observed missing-editor errors for Mastra's provider APIs.
//! Only adapter operations that may perform provider I/O retain the original handler.
//! Factory authenticates before route dispatch (`@mastra/factory/dist/factory.js:1654-1660`;
//! `auth.js:657-684`). Provider definitions are in server/handlers/processors.js:94-203,
//! server/handlers/processor-providers.js:10-61, and server/handlers/tool-providers.js:69-456.
//! Tool-provider handlers call `requireEditor` before adapter I/O; the shipped registry's
//! missing-editor response is native (`server/handlers/tool-providers.js:30-32`).

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{Original, native_json, original};
const REGISTRY_SNAPSHOT: &str = include_str!("factory-mastra-api-providers.snapshot.json");

fn registry_value() -> Result<Value, serde_json::Error> {
    serde_json::from_str(REGISTRY_SNAPSHOT)
}

fn editor_error_key(path: &str) -> Option<&'static str> {
    if path == "/api/processor-providers" || path.starts_with("/api/processor-providers/") {
        Some("processorProviders")
    } else if path == "/api/tool-providers" || path.starts_with("/api/tool-providers/") {
        Some("toolProviders")
    } else {
        None
    }
}

fn processor_id(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/api/processors/")?;
    (!id.is_empty() && !id.contains('/')).then_some(id)
}
fn processor_execute_id(path: &str) -> Option<&str> {
    let tail = path.strip_prefix("/api/processors/")?;
    let (id, suffix) = tail.split_once('/')?;
    (suffix == "execute" && !id.is_empty()).then_some(id)
}

fn error(status: StatusCode, message: &str, headers: &axum::http::HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn validation_error(
    context: &str,
    field: &str,
    message: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": format!("Invalid {context}"),
            "issues": [{"field": field, "message": message}]
        }),
        headers,
    )
}
fn provider_error(path: &str, headers: &axum::http::HeaderMap) -> Response {
    let key = editor_error_key(path).unwrap_or("toolProviders");
    match registry_value().and_then(|snapshot| {
        snapshot
            .get(key)
            .cloned()
            .ok_or_else(|| serde_json::Error::io(std::io::Error::other("missing provider error")))
    }) {
        Ok(body) => native_json(StatusCode::INTERNAL_SERVER_ERROR, body, headers),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to load Mastra API registry",
            headers,
        ),
    }
}

fn valid_processor_messages(value: &Value) -> bool {
    value.as_array().is_some_and(|messages| {
        messages.iter().all(|message| {
            let Some(object) = message.as_object() else {
                return false;
            };
            object
                .get("role")
                .and_then(Value::as_str)
                .is_some_and(|role| {
                    matches!(role, "system" | "user" | "assistant" | "tool" | "signal")
                })
                && object.contains_key("content")
        })
    })
}

async fn execute_processor(request: Request, processor_id: &str) -> Response {
    let (parts, body) = request.into_parts();
    let invalid = |message| error(StatusCode::BAD_REQUEST, message, &parts.headers);
    let Ok(bytes) = to_bytes(body, 1_048_576).await else {
        return invalid("Invalid request body");
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid("Invalid request body");
    };
    let Some(object) = body.as_object() else {
        return invalid("Invalid request body");
    };
    let Some(phase) = object.get("phase").and_then(Value::as_str) else {
        return validation_error(
            "request body",
            "phase",
            "Invalid option: expected one of \"input\"|\"inputStep\"|\"outputStream\"|\"outputResult\"|\"outputStep\"|\"toolResult\"|\"llmRequest\"",
            &parts.headers,
        );
    };
    let Some(messages) = object.get("messages") else {
        return invalid("Invalid request body");
    };
    if !valid_processor_messages(messages) {
        return invalid("Invalid request body");
    }
    if !matches!(
        phase,
        "input"
            | "inputStep"
            | "outputStream"
            | "outputResult"
            | "outputStep"
            | "toolResult"
            | "llmRequest"
    ) {
        return validation_error(
            "request body",
            "phase",
            "Invalid option: expected one of \"input\"|\"inputStep\"|\"outputStream\"|\"outputResult\"|\"outputStep\"|\"toolResult\"|\"llmRequest\"",
            &parts.headers,
        );
    }
    if phase == "llmRequest" {
        return invalid(
            "llmRequest phase cannot be executed directly. It runs on the provider prompt during an agent call.",
        );
    }
    let Some(processor) = registry_value().ok().and_then(|snapshot| {
        snapshot
            .get("processorDetails")
            .and_then(|details| details.get(processor_id).cloned())
    }) else {
        return error(StatusCode::NOT_FOUND, "Processor not found", &parts.headers);
    };
    if phase == "outputStream" {
        return invalid("outputStream phase cannot be executed directly. Use streaming instead.");
    }
    let supports_phase = processor
        .get("phases")
        .and_then(Value::as_array)
        .is_some_and(|phases| phases.iter().any(|entry| entry.as_str() == Some(phase)));
    if phase == "inputStep" && supports_phase {
        let messages = messages.clone();
        return native_json(
            StatusCode::OK,
            json!({
                "success": true,
                "phase": phase,
                "messages": messages,
                "messageList": {"messages": messages}
            }),
            &parts.headers,
        );
    }
    let message = if phase == "toolResult" {
        format!("Unknown phase: {phase}")
    } else {
        format!("Processor does not support {phase} phase")
    };
    invalid(&message)
}

fn tool_provider_editor_error(headers: &HeaderMap) -> Option<Response> {
    match registry_value() {
        Ok(snapshot) => snapshot
            .get("toolProviders")
            .filter(|body| body.get("error").is_some())
            .cloned()
            .map(|body| native_json(StatusCode::INTERNAL_SERVER_ERROR, body, headers)),
        Err(_) => Some(native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Unable to load Mastra API registry"}),
            headers,
        )),
    }
}

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let processor_id = processor_id(&path).map(str::to_owned);
    let execute_id = processor_execute_id(&path).map(str::to_owned);
    let supported_catalog = matches!(path.as_str(), "/api/embedders" | "/api/processors");
    let provider_route = editor_error_key(&path).is_some();
    let processor_detail = processor_id.is_some();
    if !supported_catalog && !provider_route && !processor_detail && execute_id.is_none() {
        return original::proxy(State(original), request).await;
    }
    if !local_auth_host(&request) {
        return original::proxy(State(original), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    if let Some(execute_id) = execute_id {
        if request.method() != Method::POST {
            return error(StatusCode::NOT_FOUND, "Not found", request.headers());
        }
        return execute_processor(request, &execute_id).await;
    }
    if provider_route {
        let headers = request.headers().clone();
        let path = request.uri().path().to_owned();
        let is_authorize = path.ends_with("/authorize") && request.method() == Method::POST;
        let is_connection_status =
            path.ends_with("/connection-status") && request.method() == Method::POST;
        let is_connection_update =
            path.contains("/connections/") && request.method() == Method::PATCH;
        if is_authorize || is_connection_status || is_connection_update {
            let (parts, body) = request.into_parts();
            let parsed = to_bytes(body, 1_048_576)
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let valid = parsed.as_ref().is_some_and(|value| {
                if is_authorize {
                    value
                        .get("toolkit")
                        .and_then(Value::as_str)
                        .is_some_and(|toolkit| !toolkit.is_empty())
                } else if is_connection_status {
                    value
                        .get("items")
                        .and_then(Value::as_array)
                        .is_some_and(|items| {
                            items.iter().all(|item| {
                                item.get("connectionId").and_then(Value::as_str).is_some()
                                    && item.get("toolkit").and_then(Value::as_str).is_some()
                            })
                        })
                } else {
                    value.get("label").is_some_and(|label| {
                        label.is_null()
                            || label.as_str().is_some_and(|label| {
                                label.len() <= 32
                                    && label.chars().all(|c| {
                                        c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-')
                                    })
                            })
                    })
                }
            });
            if !valid {
                let (field, message) = if is_authorize {
                    (
                        "toolkit",
                        "Invalid input: expected string, received undefined",
                    )
                } else if is_connection_status {
                    ("items", "Invalid input: expected array, received undefined")
                } else {
                    ("label", "Invalid input")
                };
                return validation_error("request body", field, message, &parts.headers);
            }
            return provider_error(&path, &parts.headers);
        }
        if request.method() == Method::GET
            && (path.ends_with("/connection-fields") || path.ends_with("/connections"))
        {
            let query = request.uri().query().unwrap_or_default();
            if !query.split('&').any(|pair| {
                pair.split_once('=')
                    .is_some_and(|(key, value)| key == "toolkit" && !value.is_empty())
            }) {
                return validation_error(
                    "query parameters",
                    "toolkit",
                    "Invalid input: expected string, received undefined",
                    request.headers(),
                );
            }
        }
        if request.method() == Method::GET
            && path.ends_with("/tools")
            && let Some(field) = request.uri().query().and_then(|query| {
                query.split('&').find_map(|pair| {
                    pair.split_once('=').and_then(|(key, value)| {
                        matches!(key, "page" | "perPage")
                            .then_some((key, value))
                            .filter(|(_, value)| value.parse::<f64>().is_err())
                            .map(|(key, _)| key)
                    })
                })
            })
        {
            return validation_error(
                "query parameters",
                field,
                "Invalid input: expected number, received NaN",
                request.headers(),
            );
        }
        if request.method() == Method::GET || request.method() == Method::DELETE {
            return provider_error(&path, &headers);
        }
        return error(StatusCode::NOT_FOUND, "Not found", &headers);
    }
    if request.method() != Method::GET {
        return error(StatusCode::NOT_FOUND, "Not found", request.headers());
    }
    let parsed = registry_value().and_then(|snapshot| {
        if let Some(processor_id) = processor_id.as_deref().filter(|_| processor_detail) {
            let detail = snapshot
                .get("processorDetails")
                .and_then(|details| details.get(processor_id));
            return match detail {
                Some(detail) => Ok((StatusCode::OK, detail.clone())),
                None => Ok((
                    StatusCode::NOT_FOUND,
                    json!({"error": "Processor not found"}),
                )),
            };
        }
        let key = match editor_error_key(&path) {
            Some(key) => key,
            None if path == "/api/embedders" => "embedders",
            None => "processors",
        };
        let status = if provider_route {
            StatusCode::INTERNAL_SERVER_ERROR
        } else {
            StatusCode::OK
        };
        snapshot
            .get(key)
            .cloned()
            .map(|body| (status, body))
            .ok_or_else(|| {
                serde_json::Error::io(std::io::Error::other("missing Mastra API registry entry"))
            })
    });
    match parsed {
        Ok((status, body)) => native_json(status, body, request.headers()),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Unable to load Mastra API registry"}),
            request.headers(),
        ),
    }
}
