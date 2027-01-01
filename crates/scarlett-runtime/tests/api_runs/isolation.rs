use crate::support::{TestResult, pool, request};
use scarlett_runtime::api_runs::{
    ApiRunError, Identity, Scope, get, settings, start, ulid_to_uuid,
};
use scarlett_runtime::flow::owner;
use ulid::Ulid;

#[tokio::test]
async fn two_orgs_with_the_same_project_and_key_get_separate_runs() -> TestResult {
    let pool = pool().await?;
    let acme = Scope::new("acme", "demo")?;
    let rival = Scope::new("rival", "demo")?;
    let mine = start(&pool, &acme, request("shared", "Mine")).await?;
    let theirs = start(&pool, &rival, request("shared", "Theirs")).await?;
    assert_ne!(mine.id, theirs.id);
    assert_eq!(theirs.title, "Theirs");
    assert_eq!(get(&pool, &acme, mine.id).await?.title, "Mine");
    assert_eq!(
        get(&pool, &rival, mine.id).await,
        Err(ApiRunError::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn the_same_ulid_in_two_orgs_conflicts_instead_of_leaking() -> TestResult {
    let pool = pool().await?;
    let acme = Scope::new("acme", "demo")?;
    let rival = Scope::new("rival", "demo")?;
    let ulid = Ulid::new();
    let mut mine = request("ignored", "Mine");
    mine.identity = Identity::Ulid(ulid);
    let created = start(&pool, &acme, mine.clone()).await?;
    assert_eq!(created.id, ulid_to_uuid(ulid));
    assert_eq!(start(&pool, &rival, mine).await, Err(ApiRunError::Conflict));
    assert_eq!(
        get(&pool, &rival, created.id).await,
        Err(ApiRunError::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn a_run_id_has_at_most_one_metadata_row() -> TestResult {
    let pool = pool().await?;
    let created = start(&pool, &Scope::new("acme", "demo")?, request("a", "A")).await?;
    let duplicate = sqlx::query(
        "INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title)
         VALUES ('rival', 'demo', $1, decode(repeat('00', 32), 'hex'), 'stolen')",
    )
    .bind(created.id)
    .execute(&pool)
    .await;
    assert!(duplicate.is_err());
    Ok(())
}

#[tokio::test]
async fn settings_of_a_run_in_another_org_or_a_native_run_are_not_found() -> TestResult {
    let pool = pool().await?;
    let acme = Scope::new("acme", "demo")?;
    let rival = Scope::new("rival", "demo")?;
    let created = start(&pool, &acme, request("a", "A")).await?;
    assert_eq!(
        settings(&pool, &rival, created.id).await,
        Err(ApiRunError::NotFound)
    );
    let native = owner::start_yaml_with_id(
        &pool,
        "demo",
        "native",
        crate::support::SOURCE,
        serde_json::json!({}),
        None,
        None,
    )
    .await?;
    assert_eq!(
        settings(&pool, &acme, native).await,
        Err(ApiRunError::NotFound)
    );
    Ok(())
}
