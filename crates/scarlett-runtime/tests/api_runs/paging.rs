use crate::support::{TestResult, first_page, pool, request, scope};
use scarlett_runtime::api_runs::{ApiRunError, PAGE_MAX, PageRequest, list, start};
use uuid::Uuid;

#[tokio::test]
async fn keyset_pages_have_no_gaps_or_repeats_at_equal_timestamps() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut expected = Vec::new();
    for index in 0..25 {
        let run = start(&pool, &scope, request(&format!("k-{index}"), "Run")).await?;
        expected.push(run.id);
    }
    sqlx::query("UPDATE public.scarlett_api_runs SET created_at = '2030-01-01T00:00:00Z'")
        .execute(&pool)
        .await?;
    expected.sort();
    expected.reverse();

    let mut seen: Vec<Uuid> = Vec::new();
    let mut after = None;
    let mut pages = 0;
    loop {
        let page = list(
            &pool,
            &scope,
            &PageRequest {
                after,
                limit: 7,
                include_archived: false,
                workflow: None,
            },
        )
        .await?;
        assert!(page.runs.len() <= 7);
        seen.extend(page.runs.iter().map(|run| run.id));
        pages += 1;
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(pages, 4);
    assert_eq!(seen, expected);
    Ok(())
}

#[tokio::test]
async fn archived_runs_are_hidden_unless_requested() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let kept = start(&pool, &scope, request("a", "Kept")).await?;
    let hidden = start(&pool, &scope, request("b", "Hidden")).await?;
    sqlx::query("UPDATE public.scarlett_api_runs SET archived_at = now() WHERE run_id = $1")
        .bind(hidden.id)
        .execute(&pool)
        .await?;
    let visible = list(&pool, &scope, &first_page(10)).await?;
    assert_eq!(
        visible.runs.iter().map(|run| run.id).collect::<Vec<_>>(),
        vec![kept.id]
    );
    let all = list(
        &pool,
        &scope,
        &PageRequest {
            after: None,
            limit: 10,
            include_archived: true,
            workflow: None,
        },
    )
    .await?;
    assert_eq!(all.runs.len(), 2);
    assert!(all.next.is_none());
    Ok(())
}

#[tokio::test]
async fn page_limit_is_bounded() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    assert_eq!(
        list(&pool, &scope, &first_page(PAGE_MAX + 1)).await,
        Err(ApiRunError::TooLarge("limit"))
    );
    assert_eq!(
        list(&pool, &scope, &first_page(0)).await,
        Err(ApiRunError::Invalid("limit"))
    );
    assert!(
        list(&pool, &scope, &first_page(PAGE_MAX))
            .await?
            .runs
            .is_empty()
    );
    Ok(())
}
