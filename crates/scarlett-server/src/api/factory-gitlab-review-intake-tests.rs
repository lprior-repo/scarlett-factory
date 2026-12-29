use super::*;

const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";
const THIRD: &str = "3333333333333333333333333333333333333333";

async fn lab(auto_start: bool) -> TestResult<Mounted> {
    let mounted = mounted().await?;
    sqlx::query("DROP TRIGGER native_intake_retry_fail_once ON public.factory_work_items")
        .execute(&mounted.pool)
        .await?;
    let phases = sqlx::query(
        "UPDATE factory_board_phases SET auto_start=$1
         WHERE factory_project_id=$2 AND board_key='work' AND phase_key='pr-review'",
    )
    .bind(auto_start)
    .bind(&mounted.project)
    .execute(&mounted.pool)
    .await?;
    assert_eq!(phases.rows_affected(), 1);
    Ok(mounted)
}

struct Push<'a> {
    action: &'a str,
    author: &'a str,
    head: &'a str,
    /// Minute of the hour the merge request was last updated.
    minute: u32,
    base: &'a str,
    draft: bool,
}

const OPENED: Push<'static> = Push {
    action: "open",
    author: "maintainer",
    head: FIRST,
    minute: 0,
    base: "main",
    draft: false,
};

async fn deliver(lab: &Mounted, push: Push<'_>) -> TestResult {
    let mut attributes = json!({
        "iid":7,"action":push.action,"state":"opened","title":"Fix the parser",
        "description":"Closes #12, see also #13","draft":push.draft,
        "source_branch":"fix","target_branch":push.base,"author_id":5,
        "url":format!("http://{}/{REPOSITORY_PATH}/-/merge_requests/7", lab._requester.host),
        "created_at":"2099-01-01T00:00:00Z",
        "updated_at":format!("2099-01-01T01:{:02}:00Z", push.minute),
        "last_commit":{"id":push.head}
    });
    if push.action == "update" {
        attributes["oldrev"] = json!(FIRST);
    }
    let body = json!({
        "object_kind":"merge_request",
        "user":{"id":5,"username":push.author},
        "project":{"id":99,"path_with_namespace":REPOSITORY_PATH,
            "web_url":format!("http://{}/{REPOSITORY_PATH}", lab._requester.host)},
        "object_attributes":attributes
    });
    let delivery = format!("{}-{}-{}", push.action, push.head, push.minute);
    let response = request(
        &lab.router,
        Method::POST,
        "/web/gitlab/webhook",
        body.to_string(),
        &[
            ("x-gitlab-event", "Merge Request Hook"),
            ("x-gitlab-token", WEBHOOK_SECRET),
            ("webhook-id", &delivery),
        ],
    )
    .await?;
    let status = response.status();
    let body = response_json(response).await?;
    assert_eq!((status, body), (StatusCode::ACCEPTED, json!({"ok":true})));
    Ok(())
}

async fn card(lab: &Mounted) -> TestResult<(Value, Value, Value)> {
    Ok(sqlx::query_as(
        "SELECT b.stages, b.metadata, s.metadata::jsonb FROM factory_board_items b
         JOIN factory_work_item_sources s ON s.work_item_id=b.work_item_id
         WHERE b.factory_project_id=$1",
    )
    .bind(&lab.project)
    .fetch_one(&lab.pool)
    .await?)
}

async fn reviews(lab: &Mounted) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT status FROM factory_deferred_decisions
         WHERE factory_project_id=$1 AND work_item_id IS NOT NULL AND decision->>'type'='invokeSkill'
           AND decision->>'role'='review' AND decision->>'skillName'='factory-review'
         ORDER BY created_at, id",
    )
    .bind(&lab.project)
    .fetch_all(&lab.pool)
    .await?)
}

async fn settle_reviews(lab: &Mounted) -> TestResult {
    sqlx::query(
        "UPDATE factory_deferred_decisions SET status='succeeded', completed_at=now()
        WHERE factory_project_id=$1 AND decision->>'type'='invokeSkill'
           AND decision->>'role'='review' AND decision->>'skillName'='factory-review'",
    )
    .bind(&lab.project)
    .execute(&lab.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn merge_request_mentioning_issues_is_filed_for_review_with_its_head_and_base() -> TestResult
{
    let lab = lab(false).await?;
    deliver(&lab, OPENED).await?;
    let (stages, board, source) = card(&lab).await?;
    assert_eq!(stages, json!(["pr-review"]));
    assert_eq!(board["pullRequestHeadSha"], FIRST);
    assert!(board["pullRequestHeadAt"].is_i64());
    assert_eq!(source["baseBranch"], "main");
    assert_eq!(source["gitlabMergeRequestIid"], 7);
    assert_eq!(reviews(&lab).await?, ["proposed"]);
    Ok(())
}

#[tokio::test]
async fn automatic_review_starts_only_for_a_trusted_author() -> TestResult {
    let trusted = lab(true).await?;
    deliver(&trusted, OPENED).await?;
    assert_eq!(reviews(&trusted).await?, ["pending"]);

    let outside = lab(true).await?;
    deliver(
        &outside,
        Push {
            author: "alice",
            ..OPENED
        },
    )
    .await?;
    card(&outside).await?;
    assert!(
        !reviews(&outside)
            .await?
            .iter()
            .any(|status| status == "pending")
    );
    Ok(())
}

#[tokio::test]
async fn a_draft_waits_for_a_person_until_a_push_after_it_is_ready() -> TestResult {
    let lab = lab(true).await?;
    deliver(
        &lab,
        Push {
            draft: true,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(reviews(&lab).await?, ["proposed"]);

    settle_reviews(&lab).await?;
    deliver(
        &lab,
        Push {
            action: "update",
            head: SECOND,
            minute: 5,
            draft: true,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(reviews(&lab).await?, ["succeeded", "proposed"]);

    // A delayed ready notification for the previous head cannot promote this draft.
    deliver(
        &lab,
        Push {
            action: "update",
            head: FIRST,
            minute: 3,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(card(&lab).await?.1["pullRequestHeadSha"], SECOND);
    assert_eq!(reviews(&lab).await?, ["succeeded", "proposed"]);

    deliver(
        &lab,
        Push {
            action: "update",
            head: SECOND,
            minute: 10,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(card(&lab).await?.1["draft"], false);
    assert_eq!(reviews(&lab).await?, ["succeeded", "pending"]);

    settle_reviews(&lab).await?;
    deliver(
        &lab,
        Push {
            action: "update",
            head: THIRD,
            minute: 15,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(reviews(&lab).await?, ["succeeded", "succeeded", "pending"]);
    Ok(())
}

#[tokio::test]
async fn a_ready_draft_promotes_only_its_automatic_review_proposal() -> TestResult {
    let lab = lab(true).await?;
    deliver(
        &lab,
        Push {
            draft: true,
            ..OPENED
        },
    )
    .await?;
    let (card_id, evaluation_id): (String, String) = sqlx::query_as(
        "SELECT work_item_id, evaluation_id FROM factory_deferred_decisions
         WHERE factory_project_id=$1 AND decision->>'type'='invokeSkill' LIMIT 1",
    )
    .bind(&lab.project)
    .fetch_one(&lab.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,
            work_item_id,idempotency_key,causal_chain,decision,status,attempts,
            delivery_generation,failure_occurrence,available_at,created_at,updated_at)
         VALUES (gen_random_uuid(),'local',$1,$2,$3,'unrelated-plan','[]'::jsonb,$4,
            'proposed',0,0,0,now(),now(),now())",
    )
    .bind(&lab.project)
    .bind(&evaluation_id)
    .bind(&card_id)
    .bind(
        json!({"type":"invokeSkill","idempotencyKey":"unrelated-plan",
        "role":"review","skillName":"factory-other","arguments":"unrelated"}),
    )
    .execute(&lab.pool)
    .await?;

    deliver(
        &lab,
        Push {
            action: "update",
            head: FIRST,
            minute: 5,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(reviews(&lab).await?, ["pending"]);
    let unrelated: String = sqlx::query_scalar(
        "SELECT status FROM factory_deferred_decisions
         WHERE factory_project_id=$1 AND idempotency_key='unrelated-plan'",
    )
    .bind(&lab.project)
    .fetch_one(&lab.pool)
    .await?;
    assert_eq!(unrelated, "proposed");
    Ok(())
}

#[tokio::test]
async fn a_push_after_a_review_asks_for_exactly_one_more() -> TestResult {
    let lab = lab(true).await?;
    deliver(&lab, OPENED).await?;

    // The waiting review will read the new head, so no second one is queued.
    let second = Push {
        action: "update",
        head: SECOND,
        minute: 5,
        base: "release",
        ..OPENED
    };
    deliver(&lab, second).await?;
    let (_, board, source) = card(&lab).await?;
    assert_eq!(board["pullRequestHeadSha"], SECOND);
    assert_eq!(source["baseBranch"], "release");
    assert_eq!(source["gitlabMergeRequestIid"], 7);
    assert_eq!(reviews(&lab).await?, ["pending"]);

    settle_reviews(&lab).await?;
    let third = |minute| Push {
        action: "update",
        head: THIRD,
        minute,
        ..OPENED
    };
    deliver(&lab, third(10)).await?;
    assert_eq!(reviews(&lab).await?, ["succeeded", "pending"]);

    // Neither the same head nor a late older event starts anything.
    settle_reviews(&lab).await?;
    deliver(&lab, third(11)).await?;
    deliver(
        &lab,
        Push {
            action: "update",
            head: SECOND,
            minute: 6,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(card(&lab).await?.1["pullRequestHeadSha"], THIRD);
    assert_eq!(reviews(&lab).await?, ["succeeded", "succeeded"]);

    // Going back to an earlier commit is a new push.
    deliver(
        &lab,
        Push {
            action: "update",
            head: SECOND,
            minute: 20,
            ..OPENED
        },
    )
    .await?;
    assert_eq!(reviews(&lab).await?, ["succeeded", "succeeded", "pending"]);
    Ok(())
}

#[tokio::test]
async fn a_push_to_a_card_outside_review_only_records_the_head() -> TestResult {
    let lab = lab(true).await?;
    deliver(&lab, OPENED).await?;
    settle_reviews(&lab).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"intake\"]' WHERE factory_project_id=$1")
        .bind(&lab.project)
        .execute(&lab.pool)
        .await?;
    deliver(
        &lab,
        Push {
            action: "update",
            head: SECOND,
            minute: 5,
            ..OPENED
        },
    )
    .await?;
    let (stages, board, _) = card(&lab).await?;
    assert_eq!(stages, json!(["intake"]));
    assert_eq!(board["pullRequestHeadSha"], SECOND);
    assert_eq!(reviews(&lab).await?, ["succeeded"]);
    Ok(())
}
