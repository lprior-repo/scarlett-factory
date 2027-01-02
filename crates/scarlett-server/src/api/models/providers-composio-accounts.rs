use super::{
    Authorization, Client, ConnectionQuery, Deserialize, Failure, Map, Page, PgPool, RequestAuth, Result,
    Toolkit, Value, json, valid_id,
};
use std::collections::HashMap;

impl Authorization<'_> {
    pub(super) async fn check_owner(&self, pool: &PgPool, existing: &str) -> Result<()> {
        let owned: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
            SELECT 1 FROM public.scarlett_tool_provider_connections
            WHERE "providerId" = 'composio' AND "authorId" = $1 AND "connectionId" = $2
            AND toolkit = $3 AND scope = $4 AND org_id = $5 AND project_id = $6 AND NOT revoking)"#,
        )
        .bind(self.owner)
        .bind(existing)
        .bind(self.toolkit)
        .bind(self.scope)
        .bind(self.org)
        .bind(self.project)
        .fetch_one(pool)
        .await?;
        if !owned {
            return Err(Failure::Missing);
        }
        Ok(())
    }

    pub(super) async fn save(&self, pool: &PgPool, remote: &str) -> Result<()> {
        let mut tx = pool.begin().await?;
        if let Some(existing) = self.existing {
            let updated = sqlx::query(
                r#"UPDATE public.scarlett_tool_provider_connections
                SET label = $5, "updatedAt" = now(), "updatedAtZ" = now()
                WHERE "providerId" = 'composio' AND "authorId" = $1 AND "connectionId" = $2
                AND toolkit = $3 AND scope = $4 AND org_id = $6 AND project_id = $7 AND NOT revoking"#,
            )
            .bind(self.owner)
            .bind(existing)
            .bind(self.toolkit)
            .bind(self.scope)
            .bind(self.label)
            .bind(self.org)
            .bind(self.project)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() != 1 {
                return Err(Failure::Missing);
            }
        } else {
            sqlx::query(r#"INSERT INTO public.scarlett_tool_provider_connections
                ("authorId", "providerId", "connectionId", toolkit, scope, label, org_id, project_id, "createdAt", "updatedAt")
                VALUES ($1, 'composio', $2, $3, $4, $5, $6, $7, now(), now())"#)
                .bind(self.owner).bind(remote).bind(self.toolkit).bind(self.scope).bind(self.label).bind(self.org).bind(self.project)
                .execute(&mut *tx).await?;
        }
        sqlx::query(r#"INSERT INTO public.scarlett_provider_accounts
            ("authorId", "providerId", "connectionId", account_id) VALUES ($1, 'composio', $2, $3)
            ON CONFLICT ("authorId", "providerId", "connectionId") DO UPDATE SET account_id = excluded.account_id"#)
            .bind(self.owner).bind(self.existing.map_or(remote, |id| id)).bind(remote).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct Account {
    id: String,
    toolkit: Toolkit,
    status: String,
    is_disabled: bool,
    created_at: Option<String>,
}

impl Account {
    fn matches_toolkit(&self, toolkit: &str) -> bool {
        self.toolkit.slug == toolkit
    }

    fn state(&self) -> &'static str {
        if self.is_disabled {
            return "inactive";
        }
        match self.status.as_str() {
            "ACTIVE" => "active",
            "FAILED" | "EXPIRED" => "failed",
            "INACTIVE" => "inactive",
            _ => "pending",
        }
    }
}

#[derive(sqlx::FromRow)]
struct Connection {
    id: String,
    remote: String,
    owner: String,
    toolkit: String,
    scope: String,
    label: Option<String>,
}

const VISIBLE: &str = r#"SELECT c."connectionId" AS id, coalesce(a.account_id, c."connectionId") AS remote,
    c."authorId" AS owner, c.toolkit, c.scope, c.label
    FROM public.scarlett_tool_provider_connections c
    LEFT JOIN public.scarlett_provider_accounts a USING ("providerId", "authorId", "connectionId")
    WHERE c."providerId" = 'composio' AND c.org_id = $5 AND c.project_id = $6
        AND NOT c.revoking AND ((c."authorId" = $1 AND c.scope = 'per-author')
        OR (c."authorId" = 'shared' AND c.scope = 'shared'))"#;

impl Client {
    pub(in super::super) async fn execute_tool(&self, pool: &PgPool, auth: &RequestAuth, slug: &str, body: &Value) -> Result<Value> {
        let connection = body["connectionId"].as_str().filter(|id| valid_id(id)).ok_or(Failure::Invalid("Invalid connection"))?;
        let arguments = body["arguments"].as_object().ok_or(Failure::Invalid("Arguments must be an object"))?;
        if !valid_id(slug) { return Err(Failure::Invalid("Invalid tool")); }
        let row: Connection = sqlx::query_as(&format!(r#"{VISIBLE} AND c."connectionId" = $2 AND $3::text IS NULL AND $4::text IS NULL"#))
            .bind(&auth.user_id).bind(connection).bind(Option::<&str>::None).bind(Option::<&str>::None)
            .bind(&auth.org_id).bind(auth.project_id).fetch_optional(pool).await?.ok_or(Failure::Missing)?;
        let account: Account = self.send(self.http.get(self.url(&format!("connected_accounts/{}", row.remote))?)).await?;
        if account.id != row.remote || !account.matches_toolkit(&row.toolkit) || account.state() != "active" {
            return Err(Failure::Missing);
        }
        let tool: Value = self.send(self.http.get(self.url(&format!("tools/{slug}"))?)).await?;
        if tool["slug"].as_str() != Some(slug) || tool["toolkit"]["slug"].as_str() != Some(row.toolkit.as_str()) {
            return Err(Failure::Missing);
        }
        let response: Value = self.send(self.http.post(self.url(&format!("tools/execute/{slug}"))?)
            .json(&json!({"connected_account_id":row.remote,"arguments":arguments}))).await?;
        if response["successful"] != true { return Err(Failure::Upstream); }
        Ok(json!({"data":response["data"]}))
    }

    pub(super) async fn poll(&self, pool: &PgPool, auth: &RequestAuth, id: &str) -> Result<Value> {
        if !valid_id(id) {
            return Err(Failure::Missing);
        }
        let row: Connection = sqlx::query_as(&format!(
            r#"{VISIBLE} AND coalesce(a.account_id, c."connectionId") = $2 AND $3::text IS NULL AND $4::text IS NULL"#
        ))
        .bind(&auth.user_id)
        .bind(id)
        .bind(Option::<&str>::None)
        .bind(Option::<&str>::None)
        .bind(&auth.org_id)
        .bind(auth.project_id)
        .fetch_optional(pool)
        .await?
        .ok_or(Failure::Missing)?;
        let account: Account = self
            .send(
                self.http
                    .get(self.url(&format!("connected_accounts/{id}"))?),
            )
            .await?;
        if account.id != id || !account.matches_toolkit(&row.toolkit) {
            return Err(Failure::Upstream);
        }
        let status = match account.state() {
            "active" => "completed",
            "pending" => "pending",
            _ => "failed",
        };
        Ok(json!({"status":status}))
    }

    async fn accounts(&self, rows: &[Connection]) -> Result<HashMap<String, Account>> {
        let mut found = HashMap::with_capacity(rows.len());
        for batch in rows.chunks(50) {
            let mut ids = String::new();
            for row in batch {
                if !valid_id(&row.remote) {
                    return Err(Failure::Upstream);
                }
                if !ids.is_empty() {
                    ids.push(',');
                }
                ids.push_str(&row.remote);
            }
            let mut url = self.url("connected_accounts")?;
            url.query_pairs_mut()
                .append_pair("connected_account_ids", &ids)
                .append_pair("account_type", "ALL")
                .append_pair("limit", "50");
            let page: Page<Account> = self.send(self.http.get(url)).await?;
            if page.next_cursor.is_some_and(|c| !c.is_empty()) {
                return Err(Failure::Upstream);
            }
            for account in page.items {
                found.insert(account.id.clone(), account);
            }
        }
        Ok(found)
    }

    pub(in super::super) async fn statuses(
        &self,
        pool: &PgPool,
        auth: &RequestAuth,
        ids: &[&str],
        toolkits: &[&str],
    ) -> Result<Value> {
        let rows: Vec<Connection> = sqlx::query_as(&format!(
            r#"{VISIBLE} AND (c."connectionId", c.toolkit) IN
            (SELECT * FROM unnest($2::text[], $3::text[])) AND $4::text IS NULL LIMIT 1001"#
        ))
        .bind(&auth.user_id)
        .bind(ids)
        .bind(toolkits)
        .bind(Option::<&str>::None)
        .bind(&auth.org_id)
        .bind(auth.project_id)
        .fetch_all(pool)
        .await?;
        if rows.len() > 1000 {
            return Err(Failure::Invalid(
                "Too many Composio accounts in one request",
            ));
        }
        let accounts = self.accounts(&rows).await?;
        let mut items = Map::new();
        for id in ids {
            items
                .entry(*id)
                .or_insert_with(|| json!({"connected":false}));
        }
        for row in rows {
            if accounts
                .get(&row.remote)
                .is_some_and(|a| a.matches_toolkit(&row.toolkit) && a.state() == "active")
            {
                items.insert(row.id, json!({"connected":true}));
            }
        }
        Ok(json!({"items":items}))
    }

    pub(super) async fn list(
        &self,
        pool: &PgPool,
        auth: &RequestAuth,
        query: ConnectionQuery,
    ) -> Result<Value> {
        if query.page < 1 || query.per_page < 1 {
            return Err(Failure::Invalid("page and perPage must be at least 1"));
        }
        let limit = query
            .per_page
            .checked_add(1)
            .ok_or(Failure::Invalid("Page is too large"))?;
        let offset = (query.page - 1)
            .checked_mul(query.per_page)
            .ok_or(Failure::Invalid("Page is too large"))?;
        let mut rows: Vec<Connection> = sqlx::query_as(&format!(
            r#"{VISIBLE} AND c.toolkit = $2 AND ($3::text IS NULL OR c.scope = $3)
            ORDER BY c."createdAt" DESC, c."connectionId", c."authorId" LIMIT $4 OFFSET $7"#
        ))
        .bind(&auth.user_id)
        .bind(&query.toolkit)
        .bind(query.scope)
        .bind(limit)
        .bind(&auth.org_id)
        .bind(auth.project_id)
        .bind(offset)
        .fetch_all(pool)
        .await?;
        let has_more = rows.len() > query.per_page as usize;
        if has_more {
            rows.pop();
        }
        let accounts = self.accounts(&rows).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(account) = accounts
                .get(&row.remote)
                .filter(|a| a.matches_toolkit(&row.toolkit))
            else {
                continue;
            };
            let mut item = json!({"connectionId":row.id,"status":account.state(),"label":row.label,"scope":row.scope,"authorId":row.owner});
            if let Some(date) = &account.created_at {
                item["createdAt"] = json!(date);
            }
            items.push(item);
        }
        Ok(
            json!({"items":items,"pagination":{"page":query.page,"perPage":query.per_page,"hasMore":has_more}}),
        )
    }
}
