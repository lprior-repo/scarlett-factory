use axum::{
    Router,
    extract::Request,
    http::HeaderValue,
    middleware::{self, Next},
};
use sqlx::PgPool;

pub(in super::super) const PROJECT: &str = "15000000-0000-4000-8000-000000000001";
pub(in super::super) const OTHER_PROJECT: &str = "15000000-0000-4000-8000-000000000002";

pub(in super::super) async fn mount(pool: &PgPool, router: Router) -> Result<Router, sqlx::Error> {
    for (id, name) in [
        (PROJECT, "Stored resources"),
        (OTHER_PROJECT, "Other stored resources"),
    ] {
        sqlx::query(
            r#"INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
               VALUES ($1::uuid,'local','local',$2,now(),now()) ON CONFLICT (id) DO NOTHING"#,
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    }
    Ok(router.layer(middleware::from_fn(
        async |mut request: Request, next: Next| {
            request
                .headers_mut()
                .entry("x-scarlett-project")
                .or_insert(HeaderValue::from_static(PROJECT));
            if super::super::parity::mastra::stored_scope::StoredScope::of(request.extensions())
                .is_none()
            {
                let project = request
                    .headers()
                    .get("x-scarlett-project")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| uuid::Uuid::parse_str(value).ok())
                    .unwrap_or_else(|_| uuid::Uuid::nil());
                request.extensions_mut().insert(
                    super::super::parity::mastra::stored_scope::StoredScope::new(
                        "local", project, "local",
                    ),
                );
            }
            next.run(request).await
        },
    )))
}
