//! Native OM config writes (`@mastra/factory` `routes/config.js`) on the local
//! personal path. The `mastra-memory` OM config port validates, persists and answers. Shapes the
//! port does not model (session, thread or factory addresses, custom providers, catalogs that need
//! credentials, tenants) and the port's throw or tenant-path outcomes proxy to the original.

use axum::{
    Extension,
    body::{Bytes, HttpBody, to_bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    response::Response,
};
use mastra_memory::om::{
    config_routes::{AuthState, OmAddress, OmConfigPorts, Outcome},
    config_writes::{JsonBody, put_model, put_observe_attachments, put_thresholds},
    local_credentials::AuthEntries,
};
use mastra_pg::memory_settings::PgOmSettingsStore;
use serde_json::{Map, Value, json};

use super::{
    Original, OmBoot, ProjectReads, factory_catalog_routes, factory_health, local_auth_host,
    native_json,
};
use crate::catalog_environment::{CatalogState, app_data_dir};
use crate::original;

const BODY_LIMIT: usize = 4_718_592;

/// `packs.rs` default for `modeDefaults.build` when the boot setting is absent, null, empty or falsy.
const DEFAULT_MODE_MODEL: &str = "openai/gpt-5.6-sol";

impl OmBoot {
    /// Reads `models.modeDefaults.build` and `customProviders` from the boot settings document.
    pub(crate) fn from_settings(doc: &Map<String, Value>) -> Self {
        let build = doc
            .get("models")
            .and_then(Value::as_object)
            .and_then(|models| models.get("modeDefaults"))
            .and_then(Value::as_object)
            .and_then(|defaults| defaults.get("build"));
        let (mode_default, build_unmodelled) = match build {
            Some(Value::String(model)) if !model.is_empty() => (model.clone(), false),
            Some(Value::String(_) | Value::Null | Value::Bool(false)) | None => {
                (DEFAULT_MODE_MODEL.to_owned(), false)
            }
            Some(Value::Number(number)) if number.as_f64() == Some(0.0) => {
                (DEFAULT_MODE_MODEL.to_owned(), false)
            }
            Some(_) => (DEFAULT_MODE_MODEL.to_owned(), true),
        };
        let custom_providers = doc
            .get("customProviders")
            .and_then(Value::as_array)
            .is_some_and(|providers| !providers.is_empty());
        Self {
            mode_default,
            unmodelled: build_unmodelled || custom_providers,
        }
    }
}

/// Whether the local port models this request: a credential-free catalog (no keyed provider, no
/// gateway key, no deployment, no tenant), no unmodelled boot shape, and no session, thread or
/// factory address.
fn modelled_locally(state: &CatalogState, boot: &OmBoot, addr: &OmAddress) -> bool {
    fn present(value: &Option<String>) -> bool {
        value.as_deref().is_some_and(|v| !v.is_empty())
    }
    matches!(
        state,
        CatalogState::Uncredentialed | CatalogState::StoredApiKeysOnly
    ) && !boot.unmodelled
        && !present(&addr.session_id)
        && !present(&addr.thread_id)
        && !present(&addr.factory_id)
}

/// `auth.json` as the local credential storage reads it: absent is empty, unreadable or
/// non-object is `None` (the port cannot model it).
fn local_auth(dir: Option<std::path::PathBuf>) -> Option<Map<String, Value>> {
    let Some(dir) = dir else {
        return Some(Map::new());
    };
    match std::fs::read(dir.join("auth.json")) {
        Ok(bytes) => serde_json::from_slice::<Map<String, Value>>(&bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Map::new()),
        Err(_) => None,
    }
}

/// The OM config write a request performs, chosen from its path.
enum Op {
    Thresholds,
    ObserveAttachments,
    Model(String),
}

impl Op {
    /// `None` for paths this route does not own; those proxy to the original unchanged.
    fn for_path(path: &str) -> Option<Self> {
        match path {
            "/web/config/om/thresholds" => Some(Self::Thresholds),
            "/web/config/om/observe-attachments" => Some(Self::ObserveAttachments),
            _ => path
                .strip_prefix("/web/config/om/")?
                .strip_suffix("/model")
                .filter(|role| !role.is_empty() && !role.contains('/'))
                .map(|role| Self::Model(role.to_owned())),
        }
    }
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(reads): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if *request.method() != Method::PUT {
        return original::proxy(State(original), request).await;
    }
    let op = Op::for_path(request.uri().path());
    let Some(op) = op else {
        return original::proxy(State(original), request).await;
    };
    if !local_auth_host(&request) || !factory_catalog_routes::local_origin(request.headers()) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let (parts, body) = request.into_parts();
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &parts.headers,
        );
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &parts.headers,
            );
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let body = match serde_json::from_str::<Value>(text) {
        Ok(value) => JsonBody::Parsed(value),
        Err(_) => JsonBody::Malformed,
    };
    let addr = OmAddress::from_object(match &body {
        JsonBody::Parsed(value) => value.as_object(),
        JsonBody::Malformed => None,
    });
    let modelled = modelled_locally(&reads.catalog_state, &reads.om_boot, &addr);
    let auth_map = local_auth(app_data_dir());
    let (Some(auth_map), true) = (auth_map, modelled) else {
        return proxy(original, parts, &bytes).await;
    };
    // The store blocks on its runtime; `block_in_place` keeps that off the async workers. The
    // borrows end with the block, so no store or auth state is held across the proxy `await`.
    let outcome = {
        let auth = AuthEntries::new(&auth_map);
        let no_session = |_: &str| None::<String>;
        let store = PgOmSettingsStore::new(reads.pool.clone(), tokio::runtime::Handle::current());
        let ports = OmConfigPorts {
            store: Some(&store),
            auth: AuthState::Disabled,
            catalog: &[],
            gateway_key: false,
            custom_providers: &[],
            session_model: &no_session,
            factory_default: None,
            mode_default: Some(reads.om_boot.mode_default.clone()),
            local: &auth,
            tenant_credentials: &[],
            deployment_providers: &[],
            tenant_gateway_models: &[],
        };
        tokio::task::block_in_place(|| match &op {
            Op::Thresholds => put_thresholds(&ports, &body),
            Op::ObserveAttachments => put_observe_attachments(&ports, &body),
            Op::Model(role) => put_model(&ports, role, &body),
        })
    };
    match outcome {
        Outcome::Json { status, body } => native_json(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body,
            &parts.headers,
        ),
        // Nothing was persisted before these outcomes, so the original answers them.
        Outcome::Threw(_) | Outcome::TenantPathRequired(_) => {
            proxy(original, parts, &bytes).await
        }
    }
}

async fn proxy(original: Original, parts: axum::http::request::Parts, bytes: &Bytes) -> Response {
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    original::proxy(State(original), request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn om_paths_select_their_port_operation() {
        assert!(matches!(
            Op::for_path("/web/config/om/thresholds"),
            Some(Op::Thresholds)
        ));
        assert!(matches!(
            Op::for_path("/web/config/om/observe-attachments"),
            Some(Op::ObserveAttachments)
        ));
        assert!(matches!(
            Op::for_path("/web/config/om/observer/model"),
            Some(Op::Model(role)) if role == "observer"
        ));
        for path in [
            "/web/config/om/model",
            "/web/config/om//model",
            "/web/config/om/a/b/model",
            "/web/config/om",
        ] {
            assert!(Op::for_path(path).is_none(), "{path}");
        }
    }

    fn boot(settings: Value) -> OmBoot {
        OmBoot::from_settings(settings.as_object().unwrap())
    }

    #[test]
    fn mode_default_is_the_boot_build_model() {
        let b = boot(json!({"models":{"modeDefaults":{"build":"anthropic/x"}}}));
        assert_eq!(b.mode_default, "anthropic/x");
        assert!(!b.unmodelled);
    }

    #[test]
    fn absent_or_empty_build_default_uses_the_packs_default() {
        for settings in [
            json!({"models":{"modeDefaults":{}}}),
            json!({"models":{"modeDefaults":{"build":""}}}),
            json!({"models":{"modeDefaults":{"build":null}}}),
        ] {
            let b = boot(settings);
            assert_eq!(b.mode_default, "openai/gpt-5.6-sol");
            assert!(!b.unmodelled);
        }
    }

    #[test]
    fn truthy_non_string_build_default_is_unmodelled() {
        assert!(boot(json!({"models":{"modeDefaults":{"build":5}}})).unmodelled);
        assert!(boot(json!({"models":{"modeDefaults":{"build":true}}})).unmodelled);
    }

    #[test]
    fn non_empty_custom_providers_are_unmodelled() {
        let with = boot(json!({"customProviders":[{"name":"p"}]}));
        assert!(with.unmodelled);
        let empty = boot(json!({"customProviders":[]}));
        assert!(!empty.unmodelled);
    }

    #[test]
    fn credential_free_catalog_with_plain_address_is_modelled() {
        let b = boot(json!({}));
        let plain = OmAddress::default();
        assert!(modelled_locally(&CatalogState::Uncredentialed, &b, &plain));
        assert!(modelled_locally(&CatalogState::StoredApiKeysOnly, &b, &plain));
    }

    #[test]
    fn keyed_or_deployed_catalogs_proxy() {
        let b = boot(json!({}));
        let plain = OmAddress::default();
        assert!(!modelled_locally(&CatalogState::GatewayKey, &b, &plain));
        assert!(!modelled_locally(&CatalogState::Deployment, &b, &plain));
        assert!(!modelled_locally(&CatalogState::GatewayV2NoKey, &b, &plain));
    }

    #[test]
    fn session_thread_or_factory_addresses_proxy() {
        let b = boot(json!({}));
        let session = OmAddress {
            session_id: Some("s".into()),
            ..OmAddress::default()
        };
        let thread = OmAddress {
            thread_id: Some("t".into()),
            ..OmAddress::default()
        };
        let factory = OmAddress {
            factory_id: Some("f".into()),
            ..OmAddress::default()
        };
        for addr in [session, thread, factory] {
            assert!(!modelled_locally(&CatalogState::Uncredentialed, &b, &addr));
        }
    }

    #[test]
    fn empty_address_strings_stay_local() {
        let b = boot(json!({}));
        let empty = OmAddress {
            factory_id: Some(String::new()),
            ..OmAddress::default()
        };
        assert!(modelled_locally(&CatalogState::Uncredentialed, &b, &empty));
    }

    #[test]
    fn missing_auth_file_is_empty_and_an_unreadable_one_proxies() {
        let dir = std::env::temp_dir().join(format!("om-config-auth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(local_auth(Some(dir.clone())), Some(Map::new()));
        std::fs::write(dir.join("auth.json"), b"[1,2]").unwrap();
        assert_eq!(local_auth(Some(dir.clone())), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
