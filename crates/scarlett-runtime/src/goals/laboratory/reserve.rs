use super::{Conflict, Invalid, LabError, Scope, Value, json};
use sqlx::PgConnection;
use std::path::Path;

async fn configured(path: Option<&Path>) -> Result<u8,LabError> {
    match path {
        Some(path) => super::super::load(path).await.map(|file| file.improvement_share_percent).map_err(|_| Conflict("Unable to load improvement share")),
        None => Ok(20),
    }
}

pub(super) async fn status(db: &mut PgConnection, s: Scope<'_>, path: Option<&Path>) -> Result<Value,LabError> {
    let share = configured(path).await?;
    let history: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('share',share,'reason',reason,'from',interrupted_at,'to',restored_at)
        FROM factory_improvement_capacity_interruptions WHERE org_id=$1 AND project_id=$2 ORDER BY interrupted_at DESC LIMIT 12")
        .bind(s.org).bind(s.project).fetch_all(db).await?;
    Ok(json!({"sharePercent":share,"interrupted":history.first().is_some_and(|v| v["to"].is_null()),"history":history}))
}

pub(super) async fn change(db: &mut PgConnection, s: Scope<'_>, path: Option<&Path>, reason: Option<String>) -> Result<Value,LabError> {
    let share = f64::from(configured(path).await?)/100.0;
    match reason {
        Some(reason) => {
            if !super::protocol::text(&reason) { return Err(Invalid("Record the reason for recovery or the budget ceiling")); }
            let result = sqlx::query("INSERT INTO factory_improvement_capacity_interruptions(org_id,project_id,id,share,reason,interrupted_by)
                VALUES($1,$2,gen_random_uuid(),$3,$4,$5) ON CONFLICT DO NOTHING")
                .bind(s.org).bind(s.project).bind(share).bind(reason).bind(s.owner).execute(&mut *db).await?;
            if result.rows_affected()==0 { return Err(Conflict("Reservation already interrupted")); }
        }
        None => {
            let changed=sqlx::query("UPDATE factory_improvement_capacity_interruptions SET restored_at=clock_timestamp(),restored_by=$3 WHERE org_id=$1 AND project_id=$2 AND restored_at IS NULL")
                .bind(s.org).bind(s.project).bind(s.owner).execute(&mut *db).await?;
            if changed.rows_affected()==0 { return Err(Conflict("No interrupted improvement reservation")); }
        }
    }
    status(db,s,path).await
}
