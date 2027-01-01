use crate::support::{TestResult, first_page, pool, request, scope};
use scarlett_runtime::api_runs::{
    Action, ApiRunError, Parent, RunStatus, apply, get, list, resolve, run_exists, start,
};
use uuid::Uuid;

#[tokio::test]
async fn other_projects_look_exactly_like_missing_runs() -> TestResult {
    let pool = pool().await?;
    let mine = scope("demo")?;
    let theirs = scope("other")?;
    let mut body = request("a", "Mine");
    body.alias = Some("mine".to_owned());
    let created = start(&pool, &mine, body.clone()).await?;
    let absent = Uuid::new_v4();

    assert_eq!(
        get(&pool, &theirs, created.id).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(
        get(&pool, &theirs, absent).await,
        Err(ApiRunError::NotFound)
    );
    assert!(!run_exists(&pool, &theirs, created.id).await?);
    assert_eq!(
        resolve(&pool, &theirs, "mine").await,
        Err(ApiRunError::NotFound)
    );
    assert!(list(&pool, &theirs, &first_page(10)).await?.runs.is_empty());
    assert_eq!(list(&pool, &mine, &first_page(10)).await?.runs.len(), 1);

    for (index, action) in [Action::Cancel, Action::Kill].into_iter().enumerate() {
        let id = format!("req-{index}");
        assert_eq!(
            apply(&pool, &theirs, created.id, action, &id).await,
            apply(&pool, &theirs, absent, action, &id).await,
        );
        assert_eq!(
            apply(&pool, &theirs, created.id, action, &id).await,
            Err(ApiRunError::NotFound)
        );
    }
    assert_eq!(get(&pool, &mine, created.id).await?.lifecycle,
        RunStatus::Running);

    let mut child = request("child", "Child");
    child.parent = Some(Parent::Ulid(created.ulid()));
    assert_eq!(
        start(&pool, &theirs, child.clone()).await,
        Err(ApiRunError::NotFound)
    );
    child.parent = Some(Parent::Alias("mine".to_owned()));
    assert_eq!(
        start(&pool, &theirs, child.clone()).await,
        Err(ApiRunError::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn same_org_and_project_names_in_another_org_are_separate() -> TestResult {
    let pool = pool().await?;
    let mine = scope("demo")?;
    let foreign = scarlett_runtime::api_runs::Scope::new("other-org", "demo")?;
    let created = start(&pool, &mine, request("a", "Mine")).await?;
    assert_eq!(
        get(&pool, &foreign, created.id).await,
        Err(ApiRunError::NotFound)
    );
    assert!(list(&pool, &foreign, &first_page(5)).await?.runs.is_empty());
    Ok(())
}
