use std::rc::Rc;

use serde_json::{Value, json};

use crate::linear::error::LinearError;
use crate::linear::graphql::Client;
use crate::linear::intake::{list_items, list_sources};
use crate::linear::refresh::{ConnectionStoreAsync, Fut, RefreshCoordinator};
use crate::linear::transport::LinearHttp;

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

fn empty_page() -> Value {
    json!({ "items": [], "nextCursor": null })
}
