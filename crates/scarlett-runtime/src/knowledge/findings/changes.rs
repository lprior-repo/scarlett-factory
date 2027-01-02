use super::{Access, DateTime, Failure, PgConnection, Result, Selected, Utc, Uuid, Value, Work, json};

pub(super) struct Assignment {
    pub card: Uuid,
    pub kind: Work,
    pub owner: String,
    pub replaces: Option<Uuid>,
}

impl Access<'_> {
    pub(super) async fn assign(&self, db: &mut PgConnection, root: &Selected, work: Assignment) -> Result<Value> {
        if !root.live || root.state == "vote" { return Err(Failure::Conflict); }
        let found: Option<Uuid> = sqlx::query_scalar("SELECT id FROM factory_board_items WHERE org_id=$1
            AND factory_project_id=$2 AND id=$3 FOR UPDATE")
            .bind(self.org).bind(self.project).bind(work.card).fetch_optional(&mut *db).await?;
        if found.is_none() { return Err(Failure::Missing); }
        if let Some(old) = work.replaces {
            let previous = self.selected(db, old).await?;
            if previous.series != root.series || root.state != "verified" { return Err(Failure::Conflict); }
            let changed = sqlx::query("UPDATE engineering_work SET replaced_at=clock_timestamp()
                WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND scope_id=$4 AND finding=$5
                AND card_id=$6 AND kind=$7 AND paused_at IS NOT NULL AND replaced_at IS NULL")
                .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id)
                .bind(old).bind(work.card).bind(work.kind.label()).execute(&mut *db).await?;
            if changed.rows_affected() != 1 { return Err(Failure::Conflict); }
        }
        let changed = sqlx::query("INSERT INTO engineering_work
            (org_id,project_id,instance_key,scope_id,finding,card_id,kind,owner_id,assigned_by)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id).bind(root.id)
            .bind(work.card).bind(work.kind.label()).bind(&work.owner).bind(self.actor).execute(&mut *db).await?;
        if changed.rows_affected() != 1 { return Err(Failure::Conflict); }
        Ok(json!({"id":root.id.to_string(),"card":work.card.to_string()}))
    }

    pub(super) async fn invalidate(&self, db: &mut PgConnection, root: &Selected, state: &str, reason: &str) -> Result<Value> {
        let ids: Vec<Uuid> = sqlx::query_scalar("WITH RECURSIVE affected(id) AS (
            SELECT $5::uuid UNION SELECT e.result FROM affected a JOIN engineering_inputs e ON e.premise=a.id
            WHERE e.org_id=$1 AND e.project_id=$2 AND e.instance_key=$3 AND e.scope_id=$4 AND e.valid_until IS NULL)
            SELECT id FROM affected LIMIT 4097")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id).bind(root.id)
            .fetch_all(&mut *db).await?;
        if ids.len() > 4096 { return Err(Failure::Capacity); }
        let cards: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT card_id FROM engineering_work
            WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND scope_id=$4 AND finding=ANY($5)
            AND paused_at IS NULL ORDER BY card_id LIMIT 4097")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id).bind(&ids)
            .fetch_all(&mut *db).await?;
        if cards.len() > 4096 { return Err(Failure::Capacity); }
        if !cards.is_empty() { self.fence(db, &cards).await?; }
        let at: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()").fetch_one(&mut *db).await?;
        sqlx::query("UPDATE engineering_finding_revisions SET ended_at=$6,ended_by=$7,reason=$8,cause=$9,
            disposition=CASE WHEN id=$9 THEN $10 ELSE 'stale' END WHERE org_id=$1 AND project_id=$2
            AND instance_key=$3 AND scope_id=$4 AND id=ANY($5) AND ended_at IS NULL")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id).bind(&ids)
            .bind(at).bind(self.actor).bind(reason).bind(root.id).bind(state).execute(&mut *db).await?;
        sqlx::query("UPDATE engineering_inputs SET valid_until=$6 WHERE org_id=$1 AND project_id=$2
            AND instance_key=$3 AND scope_id=$4 AND result=ANY($5) AND valid_until IS NULL")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id).bind(&ids)
            .bind(at).execute(&mut *db).await?;
        self.notify(db, root, &ids, at).await?;
        Ok(json!({"id":root.id.to_string(),"affected":ids.len(),"paused":cards.len()}))
    }

    async fn notify(&self, db: &mut PgConnection, root: &Selected, ids: &[Uuid], at: DateTime<Utc>) -> Result<()> {
        sqlx::query("WITH paused AS (UPDATE engineering_work SET paused_at=$6 WHERE org_id=$1 AND project_id=$2
            AND instance_key=$3 AND scope_id=$4 AND finding=ANY($5) AND paused_at IS NULL
            RETURNING finding,owner_id,card_id)
            INSERT INTO engineering_notices (org_id,project_id,instance_key,scope_id,finding,recipient,card_id,sent_at)
            SELECT $1,$2,$3,$4,finding,owner_id,card_id,$6 FROM paused UNION
            SELECT $1,$2,$3,$4,id,owner_id,NULL::uuid,$6 FROM engineering_finding_revisions
            WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND scope_id=$4 AND id=ANY($5)")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&root.scope_id).bind(ids)
            .bind(at).execute(&mut *db).await?;
        Ok(())
    }

    async fn fence(&self, db: &mut PgConnection, cards: &[Uuid]) -> Result<()> {
        sqlx::query("SELECT pg_advisory_xact_lock(factory_planning_item_lock($1,$2,card::text))
            FROM unnest($3::uuid[]) AS items(card) ORDER BY card")
            .bind(self.org).bind(self.project).bind(cards).execute(&mut *db).await?;
        sqlx::query("SELECT id FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2
            AND id=ANY($3) ORDER BY id FOR UPDATE")
            .bind(self.org).bind(self.project).bind(cards).execute(&mut *db).await?;
        sqlx::query("UPDATE factory_pending_starts p SET status='retry',lease_owner=NULL,lease_expires_at=NULL,
            updated_at=clock_timestamp() FROM factory_run_bindings r JOIN factory_board_items b
            ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND r.work_item_id IN (b.id::text,b.work_item_id)
            WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.status='leased' AND p.binding_id=r.id::text
            AND r.org_id=$1 AND r.factory_project_id=$2 AND b.id=ANY($3)")
            .bind(self.org).bind(self.project).bind(cards).execute(&mut *db).await?;
        sqlx::query("UPDATE factory_deferred_decisions d SET status='retry',lease_owner=NULL,lease_expires_at=NULL,
            updated_at=clock_timestamp() FROM factory_board_items b WHERE d.org_id=$1 AND d.factory_project_id=$2
            AND d.status='leased' AND d.decision->>'type'='invokeSkill' AND b.org_id=$1 AND b.factory_project_id=$2
            AND b.id=ANY($3) AND d.work_item_id IN (b.id::text,b.work_item_id)")
            .bind(self.org).bind(self.project).bind(cards).execute(db).await?;
        Ok(())
    }
}
