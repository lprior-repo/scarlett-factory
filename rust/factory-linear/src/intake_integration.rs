//! The Linear intake integration reachable without host persistence: `listSources`,
//! `listItems` and `resolveIntakeDispatch`, which load the org's connection, fetch a
//! fresh access token (single-flight, [`crate::refresh`]), and then run GraphQL. Port
//! of `LinearIntegration.intake` in `integrations/linear/integration.js`.
//!
//! Each function is the JS method minus the host: the connection row comes from the
//! [`ConnectionStoreAsync`] port (the JS `storage.connections`), the token from the
//! [`RefreshCoordinator`] (the JS `getFreshAccessToken`), and GraphQL from the
//! [`LinearHttp`] seam through a [`Client`]. With no connection the JS returns `[]`,
//! an empty page, or `null` before any further request; the ports mirror that.

use std::rc::Rc;

use serde_json::{Value, json};

use crate::error::LinearError;
use crate::graphql::Client;
use crate::intake::{list_items, list_sources};
use crate::refresh::{ConnectionStoreAsync, Fut, RefreshCoordinator};
use crate::transport::LinearHttp;

/// `intake.listSources`: the Settings source picker — every project, then every team
/// as `linear-team:<id>`. With no connection the JS returns `[]` before any request.
pub fn list_sources_integration(
    coordinator: Rc<RefreshCoordinator>,
    store: Rc<dyn ConnectionStoreAsync>,
    http: Rc<dyn LinearHttp>,
    org_id: &str,
) -> Fut<Result<Value, LinearError>> {
    let org_id = org_id.to_owned();
    Box::pin(async move {
        let Some(connection) = store.load(&org_id).await? else {
            return Ok(Value::Array(Vec::new()));
        };
        let access_token = coordinator
            .get_fresh_access_token(&org_id, connection)
            .await?;
        let client = Client {
            http: &*http,
            access_token: &access_token,
        };
        Ok(Value::Array(list_sources(&client)?))
    })
}

/// `intake.listItems`: one page of routed intake items for `source_ids`. An empty
/// source set, or no connection, returns an empty page before any request.
pub fn list_items_integration(
    coordinator: Rc<RefreshCoordinator>,
    store: Rc<dyn ConnectionStoreAsync>,
    http: Rc<dyn LinearHttp>,
    org_id: &str,
    source_ids: Vec<String>,
    attribution_source_ids: Option<Vec<String>>,
    cursor: Option<String>,
) -> Fut<Result<Value, LinearError>> {
    let org_id = org_id.to_owned();
    Box::pin(async move {
        if source_ids.is_empty() {
            return Ok(empty_page());
        }
        let Some(connection) = store.load(&org_id).await? else {
            return Ok(empty_page());
        };
        let access_token = coordinator
            .get_fresh_access_token(&org_id, connection)
            .await?;
        let client = Client {
            http: &*http,
            access_token: &access_token,
        };
        let page = list_items(
            &client,
            &source_ids,
            attribution_source_ids.as_deref(),
            cursor.as_deref(),
        )?;
        Ok(json!({ "items": page.items, "nextCursor": page.next_cursor }))
    })
}

/// `#resolveIntakeDispatch`: the background-dispatch context — the org's OAuth
/// connection with a fresh token, plus the issue id. A non-issue source, or no
/// connection, resolves to `null`.
pub fn resolve_intake_dispatch_integration(
    coordinator: Rc<RefreshCoordinator>,
    store: Rc<dyn ConnectionStoreAsync>,
    org_id: &str,
    external_source: Value,
) -> Fut<Result<Value, LinearError>> {
    let org_id = org_id.to_owned();
    Box::pin(async move {
        let is_issue = external_source.get("type").and_then(Value::as_str) == Some("issue");
        if !is_issue {
            return Ok(Value::Null);
        }
        let Some(connection) = store.load(&org_id).await? else {
            return Ok(Value::Null);
        };
        let access_token = coordinator
            .get_fresh_access_token(&org_id, connection)
            .await?;
        Ok(json!({
            "connection": { "type": "oauth", "accessToken": access_token },
            "issueId": external_source.get("externalId"),
        }))
    })
}

/// The JS `{ items: [], nextCursor: null }` early return.
fn empty_page() -> Value {
    json!({ "items": [], "nextCursor": null })
}
