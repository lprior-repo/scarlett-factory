use super::{Access, DateTime, Failure, PgPool, Result, Utc, Uuid, Value, json};

const LOG_ROWS: i64 = 200;
const TRACE_ROWS: i64 = 1024;
const MAX_DEPTH: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Dependents,
    Why,
}

macro_rules! walk {
    ($known:literal, $next:literal) => {
        concat!(
            "WITH RECURSIVE walk(id,depth) AS (
                SELECT $5::uuid,0 UNION SELECT e.", $next, ",w.depth+1 FROM walk w
                JOIN engineering_inputs e ON e.", $known, "=w.id
                WHERE w.depth<$6 AND e.org_id=$1 AND e.project_id=$2 AND e.instance_key=$3 AND e.scope_id=ANY($4)
                AND e.valid_from<=$7 AND (e.valid_until IS NULL OR e.valid_until>$7)),
            reached AS (SELECT id,min(depth) AS depth FROM walk GROUP BY id ORDER BY 2,1 LIMIT $8)
            SELECT jsonb_build_object('depth',reached.depth,
                'finding',to_jsonb(r)-'org_id'-'project_id'-'instance_key',
                'links',(SELECT COALESCE(jsonb_agg(jsonb_build_object('id',e.", $known, ",'relation',e.relation)
                    ORDER BY e.relation,e.", $known, "),'[]') FROM engineering_inputs e JOIN reached near ON near.id=e.", $known, "
                    WHERE e.", $next, "=r.id AND e.org_id=$1 AND e.project_id=$2 AND e.instance_key=$3
                    AND e.valid_from<=$7 AND (e.valid_until IS NULL OR e.valid_until>$7)))
            FROM reached JOIN engineering_finding_revisions r ON r.id=reached.id
            WHERE r.org_id=$1 AND r.project_id=$2 AND r.instance_key=$3 AND r.scope_id=ANY($4)
            ORDER BY reached.depth,r.id"
        )
    };
}

const DEPENDENTS: &str = walk!("premise", "result");
const WHY: &str = walk!("result", "premise");

impl Direction {
    fn query(self) -> &'static str {
        match self {
            Self::Dependents => DEPENDENTS,
            Self::Why => WHY,
        }
    }
}

impl Access<'_> {
    pub async fn log(&self, pool: &PgPool) -> Result<Value> {
        let findings: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(r)-'org_id'-'project_id'-'instance_key'
            FROM engineering_finding_revisions r WHERE org_id=$1 AND project_id=$2 AND instance_key=$3
            AND scope_id=ANY($4) ORDER BY created_at DESC,id LIMIT $5")
            .bind(self.org).bind(self.project).bind(self.instance).bind(self.scopes).bind(LOG_ROWS)
            .fetch_all(pool).await?;
        let work: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(w)-'org_id'-'project_id'-'instance_key'
            FROM engineering_work w WHERE org_id=$1 AND project_id=$2 AND instance_key=$3
            AND scope_id=ANY($4) AND replaced_at IS NULL ORDER BY assigned_at DESC,finding,card_id,kind LIMIT $5")
            .bind(self.org).bind(self.project).bind(self.instance).bind(self.scopes).bind(LOG_ROWS)
            .fetch_all(pool).await?;
        let notices: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('finding',n.finding,
            'card_id',n.card_id,'sent_at',n.sent_at,'summary',r.summary,'reason',r.reason)
            FROM engineering_notices n JOIN engineering_finding_revisions r ON r.id=n.finding
            WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.scope_id=ANY($4)
            AND n.recipient=$5 ORDER BY n.sent_at DESC,n.finding LIMIT $6")
            .bind(self.org).bind(self.project).bind(self.instance).bind(self.scopes).bind(self.actor).bind(LOG_ROWS)
            .fetch_all(pool).await?;
        Ok(json!({"findings":findings,"work":work,"notices":notices}))
    }

    pub async fn trace(
        &self,
        pool: &PgPool,
        root: Uuid,
        direction: Direction,
        depth: u8,
        at: Option<DateTime<Utc>>,
    ) -> Result<Value> {
        if !(1..=MAX_DEPTH).contains(&depth) { return Err(Failure::Invalid); }
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout='10s'").execute(&mut *tx).await?;
        self.selected(&mut tx, root).await?;
        let at: DateTime<Utc> = sqlx::query_scalar("SELECT COALESCE($1,clock_timestamp())")
            .bind(at).fetch_one(&mut *tx).await?;
        let nodes: Vec<Value> = sqlx::query_scalar(direction.query())
            .bind(self.org).bind(self.project).bind(self.instance).bind(self.scopes).bind(root)
            .bind(i32::from(depth)).bind(at).bind(TRACE_ROWS + 1).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        if nodes.len() > TRACE_ROWS as usize { return Err(Failure::Capacity); }
        Ok(json!({"at":at,"nodes":nodes}))
    }
}
