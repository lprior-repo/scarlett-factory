use sqlx::PgConnection;

pub(super) enum ClaimKind { Pending, Decision }

pub(super) async fn predicate(
    conn: &mut PgConnection,
    kind: ClaimKind,
    maximum: usize,
    share: u8,
) -> Result<String, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('factory-dispatch-capacity', 0))")
        .execute(&mut *conn).await?;
    let maximum = i64::try_from(maximum).map_err(|_| sqlx::Error::Protocol("capacity too large".into()))?;
    let ordinary_limit = maximum - (maximum * i64::from(share) + 99) / 100;
    let outer = match kind {
        ClaimKind::Pending => "factory_pending_starts",
        ClaimKind::Decision => "factory_deferred_decisions",
    };
    let card = match kind {
        ClaimKind::Pending => "(SELECT r.work_item_id FROM factory_run_bindings r WHERE r.id::text=factory_pending_starts.binding_id AND r.org_id=factory_pending_starts.org_id AND r.factory_project_id=factory_pending_starts.factory_project_id)",
        ClaimKind::Decision => "factory_deferred_decisions.work_item_id",
    };
    let active = "SELECT s.org_id,s.factory_project_id,COALESCE(b.metadata->>'flowItem'='improvement',false) improvement FROM factory_pending_starts s LEFT JOIN factory_run_bindings r ON r.id::text=s.binding_id AND r.org_id=s.org_id AND r.factory_project_id=s.factory_project_id LEFT JOIN factory_board_items b ON b.id::text=r.work_item_id AND b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id WHERE s.status='leased' AND s.lease_expires_at>clock_timestamp() UNION ALL SELECT d.org_id,d.factory_project_id,COALESCE(b.metadata->>'flowItem'='improvement',false) FROM factory_deferred_decisions d LEFT JOIN factory_board_items b ON b.id::text=d.work_item_id AND b.org_id=d.org_id AND b.factory_project_id=d.factory_project_id WHERE d.status='leased' AND d.lease_expires_at>clock_timestamp() AND d.decision->>'type' IN ('invokeSkill','sendMessage','signalActivity')";
    Ok(format!("(SELECT count(*) FROM ({active}) active) < {maximum} AND (EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id={outer}.org_id AND b.factory_project_id={outer}.factory_project_id AND b.id::text={card} AND b.metadata->>'flowItem'='improvement') OR (SELECT count(*) FROM ({active}) active WHERE active.org_id={outer}.org_id AND active.factory_project_id={outer}.factory_project_id AND NOT active.improvement) < {ordinary_limit})"))
}
