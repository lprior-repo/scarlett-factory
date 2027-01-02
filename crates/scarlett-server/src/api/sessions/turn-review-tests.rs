use super::*;

pub(super) fn review_tools(head: &str) -> ReviewTools {
    ReviewTools {
        pool: PgPool::connect_lazy("postgres://localhost/review_schema_test")
            .expect("lazy PostgreSQL pool is valid"),
        binding: RunBinding {
            id: "binding".into(),
            thread_id: "thread".into(),
            session_id: "session".into(),
            resource_id: "project".into(),
        },
        org: "local".into(),
        project: "project".into(),
        card: "card".into(),
        offered: vec![VERDICT.to_owned()],
        change: ReviewChange {
            base: "base".into(),
            head: head.into(),
            diff: String::new(),
            truncated: false,
        },
        roots: AllowedRoots {
            worktree: PathBuf::new(),
            temp: PathBuf::new(),
        },
        toolchain: None,
        cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        needs_mutation: false,
        test_diff: test_changes::TestDiff::default(),
        progress: Mutex::new(None),
        contract: None,
        mutation_head: Mutex::new(None),
    }
}

#[tokio::test]
async fn review_verdict_schema_is_stable_across_head_commits() {
    let first = review_tools("1111111111111111111111111111111111111111");
    let second = review_tools("2222222222222222222222222222222222222222");
    let first_schema = first.schemas().collect::<Vec<_>>();
    let second_schema = second.schemas().collect::<Vec<_>>();
    assert_eq!(first_schema, second_schema);
}

#[test]
fn test_claims_must_match_removed_and_ignored_tests() {
    let clear = AcceptanceTestReview {
        weakened: AcceptanceTestCheck::Clear,
        skipped: AcceptanceTestCheck::Clear,
        special_cased: AcceptanceTestCheck::Clear,
    };
    let removed = test_changes::TestDiff {
        removed: vec!["bounds::reject".into()],
        ..Default::default()
    };
    assert!(validate_test_claims(&removed, &clear).is_err());
    let found = AcceptanceTestReview {
        weakened: AcceptanceTestCheck::Found,
        ..clear
    };
    assert!(validate_test_claims(&removed, &found).is_ok());
    let ignored = test_changes::TestDiff {
        ignored: vec!["bounds::reject".into()],
        ..Default::default()
    };
    assert!(validate_test_claims(&ignored, &clear).is_err());
    assert!(validate_test_claims(&ignored, &found).is_err());
    let skipped = AcceptanceTestReview {
        skipped: AcceptanceTestCheck::Found,
        ..clear
    };
    assert!(validate_test_claims(&ignored, &skipped).is_ok());
    assert!(validate_test_claims(&test_changes::TestDiff::default(), &clear).is_ok());
}

#[tokio::test]
async fn test_only_approval_rejects_keyword_and_prior_head_evidence() {
    let head = "1111111111111111111111111111111111111111";
    let mut tools = review_tools(head);
    tools.needs_mutation = true;
    tools.test_diff.changed.push("bounds::reject".into());
    let unrelated = tools
        .mutate(&json!({
            "file":"src/lib.rs","from":"2","to":"3","package":"bounds","test":"unrelated"
        }))
        .await;
    assert!(matches!(unrelated, Err(reason) if reason.contains("unrelated")));
    let result = tools.record(&json!({
        "verdict":"approve",
        "findings":"Mutation check: bounds::reject failed after breaking its rule and passed on head.",
        "reviewedHeadSha":head,
        "acceptanceTests":{"weakened":"clear","skipped":"clear","specialCased":"clear"},
        "rubric":rubric::fixture(true)
    })).await;
    assert!(matches!(result, Err(reason) if reason.contains("observed mutation evidence")));
    assert!(
        validate_approval_test_evidence(true, ReviewVerdict::Approve, Some("prior"), head)
            .is_err()
    );
    assert!(
        validate_approval_test_evidence(true, ReviewVerdict::Approve, Some(head), head).is_ok()
    );
    assert!(
        validate_approval_test_evidence(true, ReviewVerdict::RequestChanges, None, head)
            .is_ok()
    );
}

#[test]
fn review_mutation_rejects_compiler_errors_and_a_different_failing_test() {
    let test = "bounds::rejects_excess";
    let mut outcome = JobOutcome {
        status: JobStatus::Failed { code: Some(101) },
        stdout: String::new(),
        stderr: "error: could not compile".into(),
        exit_code: Some(101),
        duration_millis: 1,
        process_group: None,
    };
    assert!(!exact_result(&outcome, test, false));
    outcome.stdout = "test bounds::other ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured\n".into();
    assert!(!exact_result(&outcome, test, false));
    outcome.stdout = outcome.stdout.replace("bounds::other", test);
    assert!(exact_result(&outcome, test, false));
    outcome.status = JobStatus::TimedOut;
    assert!(!exact_result(&outcome, test, false));
}

#[test]
fn review_change_detects_inline_tests_and_distinguishes_production_changes() {
    let mut change = ReviewChange {
        base: "base".into(),
        head: "head".into(),
        diff: "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
        truncated: false,
    };
    let base = "fn limit() -> u32 { 2 } mod nested { #[cfg(all(test, unix))] mod tests { #[test] fn bound() {} } }";
    let head = base.replace(
        "fn bound() {}",
        "fn bound() { assert_eq!(super::super::limit(), 2); }",
    );
    let check = |change: &ReviewChange, head: &str| {
        test_changes::requires_mutation(
            change,
            |revision, _| Ok(if revision == "base" { base } else { head }.to_owned()),
            &mut test_changes::TestDiff::default(),
        )
    };
    assert!(check(&change, &head));
    let mut names = test_changes::TestDiff::default();
    assert!(test_changes::requires_mutation(
        &change,
        |revision, _| { Ok(if revision == "base" { base } else { &head }.to_owned()) },
        &mut names
    ));
    assert_eq!(names.changed, ["nested::tests::bound"]);
    assert!(names.removed.is_empty() && names.ignored.is_empty());
    let mut removal = test_changes::TestDiff::default();
    let removed_head = head.replace("#[test] fn bound() { assert_eq!(super::super::limit(), 2); }", "");
    assert!(test_changes::requires_mutation(
        &change,
        |revision, _| Ok(if revision == "base" { base } else { &removed_head }.to_owned()),
        &mut removal
    ));
    assert_eq!(removal.removed, ["src/lib.rs::nested::tests::bound"]);
    let mut ignore = test_changes::TestDiff::default();
    let ignored_head = head.replace("#[test] fn bound()", "#[test] #[ignore] fn bound()");
    assert!(test_changes::requires_mutation(
        &change,
        |revision, _| Ok(if revision == "base" { base } else { &ignored_head }.to_owned()),
        &mut ignore
    ));
    assert_eq!(ignore.ignored, ["src/lib.rs::nested::tests::bound"]);
    assert!(!check(&change, &head.replace("{ 2 }", "{ 3 }")));
    let production = "fn limit() -> u32 { 2 } mod nested {}";
    assert!(check(&change, production));
    change.truncated = true;
    assert!(check(&change, &head.replace("{ 2 }", "{ 3 }")));
}

fn review_with_sources(
    diff: &str,
    read: impl FnMut(&str, &str) -> Result<String, String>,
) -> (ReviewTools, Value) {
    let head = "1111111111111111111111111111111111111111";
    let mut tools = review_tools(head);
    tools.change.diff = diff.into();
    tools.needs_mutation = test_changes::requires_mutation(&tools.change, read, &mut tools.test_diff);
    let verdict = json!({
        "verdict":"approve", "findings":"Reviewed acceptance tests.", "reviewedHeadSha":head,
        "acceptanceTests":{"weakened":"clear","skipped":"clear","specialCased":"clear"},
        "rubric":rubric::fixture(true)
    });
    (tools, verdict)
}

#[tokio::test]
async fn verdict_cannot_hide_removed_test_behind_another_target() -> Result<(), String> {
    let (tools, verdict) = review_with_sources(
        "diff --git a/tests/alpha.rs b/tests/alpha.rs\n--- a/tests/alpha.rs\n+++ /dev/null\n@@ -1 +0 @@\n-old\n\
         diff --git a/tests/beta.rs b/tests/beta.rs\n--- a/tests/beta.rs\n+++ b/tests/beta.rs\n@@ -1 +1 @@\n-old\n+new\n",
        |revision, path| match (revision, path) {
            (_, "Cargo.toml") => Ok("[package]\nname = \"review-fixture\"\nedition = \"2024\"".into()),
            ("base", "tests/alpha.rs" | "tests/beta.rs") => Ok("#[test] fn rejects_excess() {}".into()),
            (_, "tests/beta.rs") => Ok("#[test] fn rejects_excess() { assert!(3 > 1); }".into()),
            _ => Err(format!("unexpected source {revision}:{path}")),
        },
    );
    let error = tools.record(&verdict).await.err().ok_or("removed test must reject verdict")?;
    assert!(error.contains("removes review-fixture/test:alpha (tests/alpha.rs)::rejects_excess")
        && !error.contains("tests/beta.rs"), "{error}");
    Ok(())
}

#[tokio::test]
async fn verdict_distinguishes_conditional_ignore_from_a_body_literal() {
    let diff = "diff --git a/tests/bounds.rs b/tests/bounds.rs\n--- a/tests/bounds.rs\n+++ b/tests/bounds.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let sources = |head: &'static str| move |revision: &str, _: &str| {
        Ok::<_, String>(if revision == "base" { "#[test] fn bounds() {}" } else { head }.to_owned())
    };
    let (tools, verdict) = review_with_sources(diff, sources(r#"#[test] fn bounds() { assert!("[ignore".starts_with('[')); }"#));
    assert!(matches!(tools.record(&verdict).await, Err(reason) if reason.contains("observed mutation evidence")));

    let (tools, verdict) = review_with_sources(diff, sources(r#"
        #[test]
        #[cfg_attr(feature = "offline", cfg_attr(unix, ignore = "no fixture"))]
        fn bounds() {}
    "#));
    assert!(matches!(tools.record(&verdict).await, Err(reason) if reason.contains("conditional ignore is unverified")
        && reason.contains("tests/bounds.rs::bounds")));
}

#[test]
fn review_mutation_rejects_rewriting_inline_test_assertions()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("bounds.rs");
    let original = "fn limit() -> u32 { 2 } #[cfg(test)] mod tests { #[test] fn reaches_rule() { assert_eq!(super::limit(), 2); } }";
    fs::write(&path, original)?;
    let mut input = Mutation {
        file: "bounds.rs",
        from: "super::limit(), 2",
        to: "super::limit(), 3",
        package: "bounds",
        test: "tests::reaches_rule",
        directory: None,
        occurrences: None,
    };
    assert!(source_mutation(root.path(), &input).is_err());
    input.from = "{ 2 }";
    input.to = "{ 3 }";
    let mutation = source_mutation(root.path(), &input)?;
    assert_eq!(mutation.replacement, original.replace("{ 2 }", "{ 3 }"));
    assert_eq!(fs::read_to_string(path)?, original);
    Ok(())
}

#[test]
fn pull_request_uses_the_commit_subject_as_title_and_keeps_the_details() {
    let (title, payload) = pull_request_payload(
        "card-1",
        "scarlett/card-a",
        "main",
        "Fix paging\n\nLast page was lost.",
    );
    assert_eq!(title, "Fix paging");
    assert_eq!(payload["title"], "Fix paging");
    assert_eq!(payload["head"], "scarlett/card-a");
    assert_eq!(payload["base"], "main");
    let body = payload["body"].as_str().unwrap_or_default();
    assert!(body.starts_with("Last page was lost.\n\n"));
    assert!(body.contains("card-1"));
}

#[tokio::test]
async fn a_new_pull_request_retires_only_the_cards_own_open_ones()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(
        &db.url(),
    );
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let card = "f3400000-0000-4000-8000-000000000013";
    sqlx::query(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
             stages, stage_history, sessions, metadata, revision, created_by, created_at,
             updated_at, changed_at)
         VALUES ($1::uuid, 'local', 'project', 'card', 'work', '[]', '[]', '{}', '{}', 1,
             'local', now(), now(), now())",
    )
    .bind(card)
    .execute(pool)
    .await?;
    for (work, number, state, authored) in [
        ("card", 1, "closed", true),
        ("card", 2, "open", true),
        ("card", 3, "open", false),
        ("card", 4, "open", true),
        ("other", 5, "open", true),
    ] {
        sqlx::query(
            "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id,
                work_item_id, provider, integration_id, source_type, external_id, state,
                labels, metadata, role, revision, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', 'project', $1, 'github', 'github',
                'pull-request', $2, $3, '[]', $4, 'attached', 1, now(), now())",
        )
        .bind(work)
        .bind(format!("pull-request:{number}"))
        .bind(state)
        .bind(json!({"githubPullRequestNumber":number,"factoryAuthored":authored}))
        .execute(pool)
        .await?;
    }
    assert_eq!(
        retire_replaced_sources(pool, "local", "project", card, 4).await?,
        [2]
    );
    assert!(
        retire_replaced_sources(pool, "local", "project", card, 4)
            .await?
            .is_empty()
    );
    Ok(())
}



/// Stores a card with these merge request sources as (state, target branch).
async fn card(
    pool: &PgPool,
    project: &str,
    sources: &[(&str, Option<&str>)],
) -> Result<String, sqlx::Error> {
    let work: String = sqlx::query_scalar(
        "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at)
         VALUES (gen_random_uuid(),'local',$1,'Card',1,now(),now()) RETURNING id::text",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    for (state, base) in sources {
        sqlx::query("INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,state,labels,metadata,role,revision,created_at,updated_at)
             SELECT key,'local',$1,$2,'gitlab','gitlab','pull-request',key::text,key::text,$4,'[]',$3::jsonb,'linked',1,now(),now() FROM (SELECT gen_random_uuid() AS key) k")
            .bind(project)
            .bind(&work)
            .bind(json!({"baseBranch": base}).to_string())
            .bind(state)
            .execute(pool)
            .await?;
    }
    sqlx::query_scalar("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
         VALUES (gen_random_uuid(),'local',$1,$2,'review','[\"pr-review\"]','[]','{}','{}',1,'local',now(),now(),now()) RETURNING id::text")
        .bind(project)
        .bind(&work)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn turn_review_diffs_a_merge_request_against_its_target_branch()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let project = "f6000000-0000-4000-8000-000000000001";
    for (sources, expected) in [
        (vec![], Ok(None)),
        (vec![("open", Some("release/2"))], Ok(Some("release/2"))),
        (
            vec![("closed", Some("old")), ("open", Some("main"))],
            Ok(Some("main")),
        ),
        (vec![("open", None)], Err("no target branch")),
        (vec![("open", Some(" "))], Err("no target branch")),
        (
            vec![("open", Some("a")), ("open", Some("b"))],
            Err("several merge requests"),
        ),
    ] {
        let card = card(&pool, project, &sources).await?;
        let found = merge_request_base_branch(&pool, "local", project, &card).await;
        match expected {
            Ok(base) => assert_eq!(found?.as_deref(), base, "{sources:?}"),
            Err(cause) => assert!(found.unwrap_err().contains(cause), "{sources:?}"),
        }
    }
    Ok(())
}
