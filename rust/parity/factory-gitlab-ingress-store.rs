//! PostgreSQL ports for GitLab ingress: the `integration_subscriptions` store and the
//! `source_control_sessions` lookup. Every query is scoped to the `gitlab` integration, as the
//! original `forIntegration("gitlab")` storage is.

use factory_gitlab::subscriptions::{
    Subscription, SubscriptionData, SubscriptionFields, SubscriptionStore,
};
use factory_integration_core::subscription_session::{SessionLookup, SessionRow};
use factory_integration_core::{BoxFuture, Failure};
use factory_integration_core::member_access::GitLabMemberAccess;
use serde_json::Value;
use super::DirectGitLab;
use sqlx::{FromRow, PgPool};

const INTEGRATION_ID: &str = "gitlab";

const SELECT_COLUMNS: &str = "id::text AS id, org_id, target_key, session_id, resource_id, \
    thread_id, status, data";

#[derive(Clone)]
pub(crate) struct PgSubscriptionStore {
    pool: PgPool,
}

impl PgSubscriptionStore {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(FromRow)]
struct SubscriptionRow {
    id: String,
    org_id: String,
    target_key: String,
    session_id: Option<String>,
    resource_id: Option<String>,
    thread_id: Option<String>,
    status: String,
    data: serde_json::Value,
}

impl SubscriptionRow {
    fn into_subscription(self) -> Result<Subscription, sqlx::Error> {
        let data: SubscriptionData = serde_json::from_value(self.data)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        Ok(Subscription {
            id: self.id,
            fields: SubscriptionFields {
                org_id: self.org_id,
                target_key: self.target_key,
                session_id: self.session_id,
                // The column is nullable, but the port models an absent resource or thread as "".
                resource_id: self.resource_id.unwrap_or_default(),
                thread_id: self.thread_id.unwrap_or_default(),
                status: self.status,
                data,
            },
        })
    }
}

fn into_subscriptions(rows: Vec<SubscriptionRow>) -> Result<Vec<Subscription>, sqlx::Error> {
    rows.into_iter()
        .map(SubscriptionRow::into_subscription)
        .collect()
}

impl SubscriptionStore for PgSubscriptionStore {
    type Error = sqlx::Error;

    async fn list_by_target(&self, target_key: &str) -> Result<Vec<Subscription>, sqlx::Error> {
        let sql = format!(
            "SELECT {SELECT_COLUMNS} FROM integration_subscriptions \
             WHERE integration_id = $1 AND target_key = $2 ORDER BY created_at ASC"
        );
        let rows = sqlx::query_as::<_, SubscriptionRow>(&sql)
            .bind(INTEGRATION_ID)
            .bind(target_key)
            .fetch_all(&self.pool)
            .await?;
        into_subscriptions(rows)
    }

    async fn list_by_session(
        &self,
        session_id: Option<&str>,
    ) -> Result<Vec<Subscription>, sqlx::Error> {
        // JavaScript `where: { sessionId: null }` compiles to `IS NULL`, not `= NULL`.
        let sql = format!(
            "SELECT {SELECT_COLUMNS} FROM integration_subscriptions \
             WHERE integration_id = $1 AND session_id IS NOT DISTINCT FROM $2 \
             ORDER BY created_at ASC"
        );
        let rows = sqlx::query_as::<_, SubscriptionRow>(&sql)
            .bind(INTEGRATION_ID)
            .bind(session_id)
            .fetch_all(&self.pool)
            .await?;
        into_subscriptions(rows)
    }

    async fn list_by_thread(
        &self,
        resource_id: &str,
        thread_id: &str,
    ) -> Result<Vec<Subscription>, sqlx::Error> {
        let sql = format!(
            "SELECT {SELECT_COLUMNS} FROM integration_subscriptions \
             WHERE integration_id = $1 AND resource_id = $2 AND thread_id = $3 \
             ORDER BY created_at ASC"
        );
        let rows = sqlx::query_as::<_, SubscriptionRow>(&sql)
            .bind(INTEGRATION_ID)
            .bind(resource_id)
            .bind(thread_id)
            .fetch_all(&self.pool)
            .await?;
        into_subscriptions(rows)
    }

    async fn create(&self, fields: SubscriptionFields) -> Result<Subscription, sqlx::Error> {
        let data = serde_json::to_value(&fields.data)
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let sql = format!(
            "INSERT INTO integration_subscriptions \
             (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, \
              data, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, now(), now()) \
             RETURNING {SELECT_COLUMNS}"
        );
        let row = sqlx::query_as::<_, SubscriptionRow>(&sql)
            .bind(INTEGRATION_ID)
            .bind(fields.org_id.as_str())
            .bind(fields.target_key.as_str())
            .bind(fields.session_id.as_deref())
            .bind(fields.resource_id.as_str())
            .bind(fields.thread_id.as_str())
            .bind(fields.status.as_str())
            .bind(data)
            .fetch_one(&self.pool)
            .await?;
        row.into_subscription()
    }

    async fn update_status(&self, id: &str, status: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE integration_subscriptions SET status = $3, updated_at = now() \
             WHERE integration_id = $1 AND id = $2::uuid",
        )
        .bind(INTEGRATION_ID)
        .bind(id)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM integration_subscriptions WHERE integration_id = $1 AND id = $2::uuid",
        )
        .bind(INTEGRATION_ID)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct PgSessionLookup {
    pool: PgPool,
}

impl PgSessionLookup {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(FromRow)]
struct SessionRecord {
    user_id: String,
    org_id: String,
    project_repository_id: String,
}

impl SessionLookup for PgSessionLookup {
    fn get_by_session_id<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Option<SessionRow>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, SessionRecord>(
                "SELECT user_id, org_id, project_repository_id \
                 FROM source_control_sessions WHERE session_id = $1 LIMIT 1",
            )
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Failure(error.to_string()))?;
            Ok(row.map(|row| SessionRow {
                user_id: Some(row.user_id),
                org_id: Some(row.org_id),
                project_repository_id: Some(row.project_repository_id),
            }))
        })
    }
}

impl GitLabMemberAccess for DirectGitLab {
    fn member_access_level<'a>(
        &'a self,
        _connection_id: &'a str,
        project_id: &'a str,
        username: &'a str,
    ) -> BoxFuture<'a, Option<i64>> {
        Box::pin(async move {
            // Every failure yields `None`, which fails the gate closed, as the original `.catch` does.
            let members = self
                .read_project(
                    project_id,
                    &["members", "all"],
                    &[("query", username), ("page", "1"), ("per_page", "100")],
                )
                .await
                .ok()
                .flatten();
            Ok(members.and_then(|members| access_level_for(&members, username)))
        })
    }
}

/// The access level of the first non-blocked member whose username matches case-insensitively.
fn access_level_for(members: &Value, username: &str) -> Option<i64> {
    let wanted = username.to_lowercase();
    members
        .as_array()?
        .iter()
        .find(|member| {
            let matches = member
                .get("username")
                .and_then(Value::as_str)
                .is_some_and(|name| name.to_lowercase() == wanted);
            matches && member.get("state").and_then(Value::as_str) != Some("blocked")
        })
        .and_then(|member| member.get("access_level")?.as_i64())
}

#[cfg(test)]
mod tests {
    use super::access_level_for;
    use serde_json::json;

    #[test]
    fn username_match_is_case_insensitive() {
        let members = json!([{"username": "Alice", "state": "active", "access_level": 30}]);
        assert_eq!(access_level_for(&members, "alice"), Some(30));
    }

    #[test]
    fn blocked_member_is_not_a_match() {
        let members = json!([{"username": "alice", "state": "blocked", "access_level": 40}]);
        assert_eq!(access_level_for(&members, "alice"), None);
    }

    #[test]
    fn non_array_body_is_no_access() {
        assert_eq!(access_level_for(&json!({}), "alice"), None);
    }
}
