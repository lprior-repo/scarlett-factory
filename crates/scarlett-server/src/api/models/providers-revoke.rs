use super::*;
use super::adapter::{self, Failure};
use scarlett_runtime::pg::tool_provider_connections::pin_count;
use sqlx::{Postgres, Transaction};

#[derive(sqlx::FromRow)]
struct Target {
    remote: String,
    revoking: bool,
}

struct Connection<'a> {
    id: &'a str,
    provider: &'a str,
    toolkit: Option<&'a str>,
    auth: &'a RequestAuth,
}

impl Connection<'_> {
    async fn target(&self, tx: &mut Transaction<'_, Postgres>) -> adapter::Result<Target> {
        sqlx::query_as(r#"SELECT coalesce(a.account_id, c."connectionId") AS remote, c.revoking
            FROM public.scarlett_tool_provider_connections c
            LEFT JOIN public.scarlett_provider_accounts a USING ("authorId", "providerId", "connectionId")
            WHERE c."authorId" = $1 AND c."providerId" = $2 AND c."connectionId" = $3
              AND c.org_id = $4 AND c.project_id = $5 AND ($6::text IS NULL OR c.toolkit = $6)
            FOR UPDATE OF c"#)
            .bind(&self.auth.user_id).bind(self.provider).bind(self.id)
            .bind(&self.auth.org_id).bind(self.auth.project_id).bind(self.toolkit)
            .fetch_optional(&mut **tx).await?.ok_or(Failure::Missing)
    }

    async fn transition(&self, tx: &mut Transaction<'_, Postgres>, remove: bool) -> adapter::Result<()> {
        let statement = if remove {
            r#"DELETE FROM public.scarlett_tool_provider_connections WHERE "authorId" = $1
                AND "providerId" = $2 AND "connectionId" = $3 AND org_id = $4 AND project_id = $5 AND revoking"#
        } else {
            r#"UPDATE public.scarlett_tool_provider_connections SET revoking = true, revoke_after = now() + interval '30 seconds' WHERE "authorId" = $1
                AND "providerId" = $2 AND "connectionId" = $3 AND org_id = $4 AND project_id = $5 AND NOT revoking"#
        };
        let result = sqlx::query(statement).bind(&self.auth.user_id).bind(self.provider)
            .bind(self.id).bind(&self.auth.org_id).bind(self.auth.project_id).execute(&mut **tx).await?;
        if result.rows_affected() != 1 {
            return Err(Failure::Conflict);
        }
        Ok(())
    }
}

pub(super) async fn dispatch(pool: &PgPool, request: Request, config: &ProviderRegistryConfig, provider: &str, id: &str) -> Response {
    let headers = request.headers();
    let auth = match project_auth(&request) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    let toolkit = query_value(&request, "toolkit");
    let connection = Connection { id, provider, toolkit: toolkit.as_deref(), auth: &auth };
    if let Err(response) = configured_tool_provider(config, provider, headers).await {
        return response;
    }
    let adapter = match adapter::resolve(config, provider) {
        Ok(adapter) => adapter,
        Err(reason) => return adapter::respond(Err(reason), headers),
    };
    let force = query_value(&request, "force").is_some_and(|value| value == "true");
    match adapter::bounded(revoke(adapter, pool, &connection, force)).await {
        Ok(Outcome::Pinned(count)) => {
            let message = format!("Connection {id} is still pinned by {count} agent(s). Pass ?force=true to disconnect anyway.");
            error(StatusCode::CONFLICT, &message, headers)
        }
        Ok(Outcome::Deleted(revoked)) => native_json(StatusCode::OK, json!({"ok":true,"revoked":revoked}), headers),
        Err(Failure::Missing) => error(StatusCode::FORBIDDEN, "You do not have permission to disconnect this connection", headers),
        Err(reason) => adapter::respond(Err(reason), headers),
    }
}

enum Outcome {
    Pinned(i64),
    Deleted(bool),
}

async fn revoke(adapter: &dyn adapter::Adapter, pool: &PgPool, connection: &Connection<'_>, force: bool) -> adapter::Result<Outcome> {
    let project = connection.auth.project_id.ok_or(Failure::Missing)?;
    let mut tx = pool.begin().await?;
    let target = connection.target(&mut tx).await?;
    if !target.revoking {
        if !force {
            let count = pin_count(&mut tx, connection.id, &connection.auth.org_id, project).await?;
            if count > 0 {
                tx.rollback().await?;
                return Ok(Outcome::Pinned(count));
            }
        }
        connection.transition(&mut tx, false).await?;
    }
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    let target = connection.target(&mut tx).await?;
    if !target.revoking {
        return Err(Failure::Conflict);
    }
    let revoked = adapter.revoke(&target.remote).await?;
    connection.transition(&mut tx, true).await?;
    tx.commit().await?;
    Ok(Outcome::Deleted(revoked))
}

#[derive(sqlx::FromRow)]
struct Pending {
    user_id: String,
    org_id: String,
    project_id: uuid::Uuid,
    id: String,
    remote: String,
}

pub(in crate::units::providers) async fn retry_due(pool: &PgPool, adapter: &dyn adapter::Adapter) -> adapter::Result<bool> {
    let mut tx = pool.begin().await?;
    let pending = sqlx::query_as::<_, Pending>(r#"SELECT c."authorId" AS user_id, c.org_id, c.project_id,
        c."connectionId" AS id, coalesce(a.account_id, c."connectionId") AS remote
        FROM public.scarlett_tool_provider_connections c
        LEFT JOIN public.scarlett_provider_accounts a USING ("authorId", "providerId", "connectionId")
        WHERE c."providerId" = 'composio' AND c.revoking AND c.revoke_after <= now()
        ORDER BY c.revoke_after, c."authorId", c."connectionId" LIMIT 1 FOR UPDATE OF c SKIP LOCKED"#)
        .fetch_optional(&mut *tx).await?;
    let Some(row) = pending else { return Ok(false); };
    let auth = RequestAuth { user_id: row.user_id, org_id: row.org_id, project_id: Some(row.project_id) };
    let connection = Connection { id: &row.id, provider: "composio", toolkit: None, auth: &auth };
    if adapter::bounded(adapter.revoke(&row.remote)).await.is_ok() {
        connection.transition(&mut tx, true).await?;
    } else {
        sqlx::query(r#"UPDATE public.scarlett_tool_provider_connections SET revoke_after = now() + interval '30 seconds'
            WHERE "authorId" = $1 AND "providerId" = 'composio' AND "connectionId" = $2"#)
            .bind(&auth.user_id).bind(&row.id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn run(pool: PgPool, config: ProviderRegistryConfig, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    let Some(client) = config.composio.as_ref() else { return; };
    let headers = HeaderMap::new();
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let cycle = async {
            interval.tick().await;
            if configured_tool_provider(&config, "composio", &headers).await.is_ok() {
                for _ in 0..16 {
                    match adapter::bounded(retry_due(&pool, client)).await {
                        Ok(true) => {},
                        _ => break,
                    }
                }
            }
        };
        tokio::select! {
            biased;
            _ = shutdown.wait_for(|stopping| *stopping) => return,
            _ = cycle => {},
        }
    }
}
