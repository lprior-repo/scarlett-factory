//! Model catalog for local uncredentialed reads, and disconnected session billing policy.

use std::sync::OnceLock;

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use indexmap::IndexMap;
use mastra_contracts::model_selection::CredentialScope;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::types::Json;

use super::factory_sandbox_env_input::{DecryptError, SecretKey};
use super::factory_session_model_policy::{self, Address};
use super::{
    Original, ProjectReads, QueryPairs, factory_projects, native_json, original,
    plain_loopback_request,
};

const OWNER: &str = "local";

#[derive(Clone, Copy)]
enum Scope {
    Organization,
    Personal,
}

enum CatalogQuery<'a> {
    Unscoped,
    Scoped(Scope),
    Project(&'a str),
    Session(Address<'a>),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return super::factory_route_registry::not_found(request.headers());
    }
    let loopback = plain_loopback_request(&request);
    match native_session_catalog(
        &storage,
        matches!(original, Original::Disabled),
        loopback,
        request.uri().query(),
        request.headers(),
    )
    .await
    {
        Some(response) => response,
        None => original::proxy(State(original), request).await,
    }
}

async fn native_session_catalog(
    storage: &ProjectReads,
    original_disabled: bool,
    loopback: bool,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Option<Response> {
    let pairs: QueryPairs<'_> =
        form_urlencoded::parse(query.unwrap_or_default().as_bytes()).collect();
    let query = match classify(&pairs) {
        Ok(query) => query,
        Err(error) => {
            return Some(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": error}),
                headers,
            ));
        }
    };
    if !loopback {
        return None;
    }
    let key = storage.sandbox_env_key.as_ref()?;
    let session = matches!(query, CatalogQuery::Session(_));
    if !storage.cold_model_catalog && (session || !default_catalog_available(storage).await) {
        return None;
    }
    let cold_session =
        (storage.cold_model_catalog && original_disabled).then_some(storage.integrations);
    match catalog(&storage.pool, key, query, cold_session).await {
        Ok(Some((status, body))) => Some(native_json(status, body, headers)),
        Ok(None) => None,
        Err(error) => {
            eprintln!("Native model catalog storage error: {error}");
            None
        }
    }
}

async fn default_catalog_available(storage: &ProjectReads) -> bool {
    match &storage.default_model_catalog {
        Some(environment) => environment.still_uncredentialed().await,
        None => false,
    }
}

pub(super) async fn provider_inventory(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return super::factory_route_registry::not_found(request.headers());
    }
    if storage.cold_model_catalog
        && plain_loopback_request(&request)
        && let Some(key) = storage.sandbox_env_key.as_ref()
        && let Some(collation) = collation()
    {
        match has_visible_credentials(&storage.pool, OWNER).await {
            Ok(false) => {
                let providers = inventory(&storage.pool, key, collation).await;
                return native_json(
                    StatusCode::OK,
                    json!({"providers": providers, "orgKeyAdmin": true}),
                    request.headers(),
                );
            }
            Ok(true) => {}
            Err(error) => eprintln!("Native provider credential lookup failed: {error}"),
        }
    }
    original::proxy(State(original), request).await
}

async fn inventory(pool: &PgPool, key: &SecretKey, collation: &CollatorBorrowed<'_>) -> Vec<Value> {
    let mut providers = vec![
        // The shipped v1 gateway advertises the bundled catalog even without a key.
        json!({"provider": "mastra", "source": "none", "orgKey": false}),
    ];
    match list_inventory(pool).await {
        Ok(rows) => match custom_inventory(&rows, key) {
            Ok(entries) => providers.extend(entries),
            Err(error) => eprintln!("Native custom provider inventory decryption failed: {error}"),
        },
        Err(error) => eprintln!("Native custom provider inventory unavailable: {error}"),
    }
    providers.sort_by(|left, right| {
        collation.compare(
            left.get("provider")
                .and_then(Value::as_str)
                .map_or("", |id| id),
            right
                .get("provider")
                .and_then(Value::as_str)
                .map_or("", |id| id),
        )
    });
    providers
}

#[derive(sqlx::FromRow)]
struct InventoryRow {
    provider_id: String,
    api_key: Option<String>,
    headers: Option<String>,
    personal: bool,
}

async fn list_inventory(pool: &PgPool) -> Result<Vec<InventoryRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT provider_id, api_key, headers, true AS personal FROM user_custom_providers \
         WHERE org_id = $1 AND user_id = $2 \
         UNION ALL \
         SELECT provider_id, api_key, headers, false AS personal FROM custom_providers \
         WHERE org_id = $1",
    )
    .bind(OWNER)
    .bind(OWNER)
    .fetch_all(pool)
    .await
}

fn custom_inventory(
    rows: &[InventoryRow],
    key: &SecretKey,
) -> Result<impl Iterator<Item = Value>, DecryptError> {
    // Factory omits all custom entries if a scoped list fails to decrypt.
    let scopes =
        rows.iter()
            .try_fold(IndexMap::<&str, (bool, bool)>::new(), |mut scopes, row| {
                check_provider_secrets(key, row.api_key.as_deref(), row.headers.as_deref())?;
                if row.provider_id != "mastra" {
                    let (user, org) = scopes.entry(&row.provider_id).or_default();
                    *user |= row.personal;
                    *org |= !row.personal;
                }
                Ok::<_, DecryptError>(scopes)
            })?;
    Ok(scopes.into_iter().map(|(id, (user, org))| {
        let mut provider = json!({
            "provider": id,
            "source": if user { "stored-user" } else { "stored-org" },
            "custom": true,
        });
        if user {
            provider["userCredential"] = json!("api_key");
        }
        if org {
            provider["orgCredential"] = json!("api_key");
            provider["orgKey"] = json!(true);
        }
        provider
    }))
}

fn check_provider_secrets(
    key: &SecretKey,
    api_key: Option<&str>,
    headers: Option<&str>,
) -> Result<(), DecryptError> {
    api_key
        .into_iter()
        .chain(headers)
        .try_for_each(|stored| key.decrypt(stored).map(drop))
}

fn classify<'a>(pairs: &'a QueryPairs<'_>) -> Result<CatalogQuery<'a>, &'static str> {
    let first = |name| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_ref())
    };
    let (resource, thread, session) = (first("resourceId"), first("threadId"), first("sessionId"));
    if resource.is_some() || thread.is_some() || session.is_some() {
        return match (resource, thread, session) {
            (Some(resource), Some(thread), session)
                if !resource.is_empty()
                    && !thread.is_empty()
                    && session.is_none_or(|id| !id.is_empty()) =>
            {
                Ok(CatalogQuery::Session(Address {
                    resource,
                    thread,
                    session: session.unwrap_or(resource),
                }))
            }
            _ => Err("invalid_session_context"),
        };
    }
    match first("scope") {
        Some("org") => Ok(CatalogQuery::Scoped(Scope::Organization)),
        Some("user") => Ok(CatalogQuery::Scoped(Scope::Personal)),
        Some(_) => Err("invalid_model_scope"),
        None => match first("factoryId").filter(|id| !id.is_empty()) {
            Some(id) => Ok(CatalogQuery::Project(id)),
            None => Ok(CatalogQuery::Unscoped),
        },
    }
}

async fn catalog(
    pool: &PgPool,
    key: &SecretKey,
    query: CatalogQuery<'_>,
    cold_session: Option<&[&str]>,
) -> Result<Option<(StatusCode, Value)>, sqlx::Error> {
    if has_visible_credentials(pool, OWNER).await? {
        return Ok(None);
    }
    let Some(collation) = collation() else {
        return Ok(None);
    };
    let scope = match query {
        CatalogQuery::Session(address) => {
            let Some(integrations) = cold_session else {
                return Ok(None);
            };
            let Some(policy) =
                factory_session_model_policy::resolve(pool, OWNER, address, integrations).await?
            else {
                return Ok(Some((
                    StatusCode::FORBIDDEN,
                    json!({"error": "session_model_policy_unavailable"}),
                )));
            };
            let (scope, user) = match policy.scope() {
                CredentialScope::Factory => (Scope::Organization, OWNER),
                CredentialScope::User => (Scope::Personal, policy.owner()),
            };
            if user != OWNER && has_visible_credentials(pool, user).await? {
                return Ok(None);
            }
            let models = read_models(pool, Some(scope), user, key, collation).await;
            return Ok(Some((StatusCode::OK, policy.catalog(models))));
        }
        CatalogQuery::Unscoped => None,
        CatalogQuery::Scoped(scope) => Some(scope),
        CatalogQuery::Project(id) => {
            if !factory_projects::is_uuid(id) {
                return Ok(None);
            }
            match project_scope(pool, id).await? {
                Some(scope) => Some(scope),
                None => {
                    return Ok(Some((
                        StatusCode::NOT_FOUND,
                        json!({"error": "factory_project_not_found"}),
                    )));
                }
            }
        }
    };
    let models = read_models(pool, scope, OWNER, key, collation).await;
    let body = if scope.is_some() {
        json!({"fallbackModelId": null, "models": models})
    } else {
        json!({"models": models})
    };
    Ok(Some((StatusCode::OK, body)))
}

async fn has_visible_credentials(pool: &PgPool, user: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM model_provider_credentials \
         WHERE org_id = $1 AND (user_id = $2 OR user_id IS NULL))",
    )
    .bind(OWNER)
    .bind(user)
    .fetch_one(pool)
    .await
}

async fn project_scope(pool: &PgPool, id: &str) -> Result<Option<Scope>, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT model_scope IS NOT DISTINCT FROM 'user' FROM factory_projects \
         WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(OWNER)
    .bind(id)
    .fetch_optional(pool)
    .await
    .map(|scope| {
        scope.map(|personal| {
            if personal {
                Scope::Personal
            } else {
                Scope::Organization
            }
        })
    })
}

#[derive(sqlx::FromRow)]
struct ProviderModels {
    provider_id: String,
    models: Json<Vec<String>>,
    api_key: Option<String>,
    headers: Option<String>,
    personal: bool,
}

async fn list_providers(
    pool: &PgPool,
    scope: Option<Scope>,
    user: &str,
) -> Result<Vec<ProviderModels>, sqlx::Error> {
    sqlx::query_as(
        "SELECT provider_id, models, api_key, headers, personal FROM ( \
           SELECT provider_id, models, api_key, headers, name, true AS personal FROM user_custom_providers \
           WHERE $3 AND org_id = $1 AND user_id = $2 \
           UNION ALL \
           SELECT provider_id, models, api_key, headers, name, false AS personal FROM custom_providers \
           WHERE $4 AND org_id = $1 \
         ) scoped ORDER BY personal DESC, name ASC",
    )
    .bind(OWNER)
    .bind(user)
    .bind(!matches!(scope, Some(Scope::Organization)))
    .bind(!matches!(scope, Some(Scope::Personal)))
    .fetch_all(pool)
    .await
}

async fn read_models(
    pool: &PgPool,
    scope: Option<Scope>,
    user: &str,
    key: &SecretKey,
    collation: &CollatorBorrowed<'_>,
) -> Vec<Value> {
    let providers = match list_providers(pool, scope, user).await {
        Ok(providers) => providers,
        Err(error) => {
            eprintln!("Native custom model list unavailable: {error}");
            return Vec::new();
        }
    };
    // Factory decrypts a whole scoped list before exposing any models from it.
    if let Err(error) = providers.iter().try_for_each(|row| {
        check_provider_secrets(key, row.api_key.as_deref(), row.headers.as_deref())
    }) {
        eprintln!("Native custom model list decryption failed: {error}");
        return Vec::new();
    }
    models(&providers, collation)
}

fn collation() -> Option<&'static CollatorBorrowed<'static>> {
    static COLLATION: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
    COLLATION
        .get_or_init(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok())
        .as_ref()
}

fn models(providers: &[ProviderModels], collation: &CollatorBorrowed<'_>) -> Vec<Value> {
    let mut by_id = IndexMap::new();
    providers.iter().for_each(|row| {
        row.models.iter().for_each(|model| {
            by_id
                .entry(format!("{}/{model}", row.provider_id))
                .or_insert((row, model));
        });
    });
    let mut models: Vec<_> = by_id.into_iter().collect();
    models.sort_by(|(left_id, (left, _)), (right_id, (right, _))| {
        if left.provider_id == right.provider_id {
            collation.compare(left_id, right_id)
        } else {
            collation.compare(&left.provider_id, &right.provider_id)
        }
    });
    models
        .into_iter()
        .map(|(id, (row, model))| {
            json!({
                "id": id,
                "provider": row.provider_id,
                "modelName": model,
                "hasApiKey": true,
                "credentialHolder": if row.personal { "personal" } else { "organization" },
            })
        })
        .collect()
}
