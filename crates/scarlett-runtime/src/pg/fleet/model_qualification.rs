use sqlx::PgConnection;
use super::{FleetError, ReserveRequest, model_tier_name};

pub(super) async fn admit(conn: &mut PgConnection, org: &str, request: &ReserveRequest<'_>) -> Result<(), FleetError> {
    let installed: bool = sqlx::query_scalar("SELECT to_regclass('public.factory_model_incumbents') IS NOT NULL")
        .fetch_one(&mut *conn).await?;
    if !installed { return Ok(()); }
    let tier = model_tier_name(request.model_tier);
    let provider = request.provider;
    let model = request.model;
    let admitted: Option<String> = sqlx::query_scalar(r#"INSERT INTO public.factory_model_incumbents AS incumbent
        (org_id,project_id,role,tier,provider,model) VALUES ($1,$2,$3,$4,$5,$6)
        ON CONFLICT (org_id,project_id,role,tier) DO UPDATE SET provider=excluded.provider,model=excluded.model
        WHERE (incumbent.provider,incumbent.model)=(excluded.provider,excluded.model)
           OR EXISTS (SELECT 1 FROM public.factory_model_qualifications q
               JOIN public.scarlett_datasets d ON d.id=q.dataset_id AND d."organizationId"=q.org_id
                 AND d."projectId"=q.project_id AND d.version=q.dataset_version
               WHERE (q.org_id,q.project_id,q.role,q.tier)=(incumbent.org_id,incumbent.project_id,incumbent.role,incumbent.tier)
                 AND (q.baseline_provider,q.baseline_model)=(incumbent.provider,incumbent.model)
                 AND (q.provider,q.model)=(excluded.provider,excluded.model)
                 AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(q.checks) AS check_result
                    WHERE check_result->'baselinePassed' IS DISTINCT FROM 'true'::jsonb
                       OR check_result->'replacementPassed' IS DISTINCT FROM 'true'::jsonb))
        RETURNING model"#)
        .bind(org).bind(request.project_id).bind(request.role).bind(tier).bind(provider).bind(model)
        .fetch_optional(conn).await?;
    admitted.map(|_| ()).ok_or(FleetError::UnqualifiedModel)
}
