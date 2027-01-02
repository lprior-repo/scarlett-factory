use super::Error;
use scarlett_core::fleet::{FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId,
    ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem};
use serde::Serialize;
use sqlx::PgPool;

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub mode: &'static str,
    pub workload: Vec<String>,
    pub incumbent: Vec<String>,
    pub proposed: Vec<String>,
}

pub async fn replay(pool: &PgPool, org: &str, project: &str, incumbent: u16, proposed: u16)
    -> Result<Comparison, Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION READ ONLY").execute(&mut *tx).await?;
    let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT p.id::text, b.work_item_id, b.role, floor(extract(epoch FROM p.created_at)*1000)::bigint
         FROM public.factory_pending_starts p JOIN public.factory_run_bindings b
           ON b.org_id=p.org_id AND b.factory_project_id=p.factory_project_id AND b.id::text=p.binding_id
         WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.status IN ('sent','failed')
         ORDER BY p.created_at DESC, p.id DESC LIMIT 256")
        .bind(org).bind(project).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    compare_rows(rows, project, incumbent, proposed)
}

fn compare_rows(rows: Vec<(String, String, String, i64)>, project: &str, incumbent: u16, proposed: u16)
    -> Result<Comparison, Error> {
    let mut snapshot = FleetSnapshot::new();
    for (id, owner, role, millis) in rows.into_iter().rev() {
        snapshot.backlog.push(WorkItem::new(WorkId::try_new(id)?, OwnerId::try_new(owner)?,
            RepoId::try_new(project)?, Role::try_new(role)?,
            Timestamp::from_millis(u64::try_from(millis).map_err(|_| Error::InvalidInput)?),
            ResourceCharge::ZERO, ModelTier::Auto));
    }
    let plan = |cap| -> Result<Vec<String>, Error> {
        let policy = FleetPolicy::new(cap, 20, ResourceBudget::UNLIMITED)?;
        Ok(FleetPlan::build(&snapshot, &policy)?.selected.into_iter()
            .map(|item| item.work_id.as_str().to_owned()).collect())
    };
    Ok(Comparison { mode: "historical_replay", incumbent: plan(incumbent)?, proposed: plan(proposed)?,
        workload: snapshot.backlog.iter().map(|item| item.work_id.as_str().to_owned()).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_caps_apply_to_the_same_historical_work() -> Result<(), Error> {
        let rows = vec![("later".into(), "b".into(), "coding".into(), 102),
            ("earlier".into(), "a".into(), "coding".into(), 101)];
        let report = compare_rows(rows, "project", 1, 2)?;
        assert_eq!(report.workload, ["earlier", "later"]);
        assert_eq!(report.incumbent, ["earlier"]);
        assert_eq!(report.proposed, ["earlier", "later"]);
        assert!(matches!(compare_rows(Vec::new(), "project", 1, 0), Err(Error::Fleet(_))));
        Ok(())
    }
}
