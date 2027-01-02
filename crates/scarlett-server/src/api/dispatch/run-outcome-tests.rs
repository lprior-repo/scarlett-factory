use super::*;
use crate::units::agent_controller::test_support::storage_at;

#[test]
fn attempt_identity_binds_real_run_scope_and_lease_fence() -> Result<(), TestError> {
    let record = PendingStart {
        id: PENDING.into(),
        org_id: FIXTURE_ORG.into(),
        factory_project_id: PROJECT.into(),
        binding_id: BINDING.into(),
        message: Some("Build fixture".into()),
        kickoff_key: "fixture".into(),
        attempts: 1,
    };
    let claim = OutcomeClaim::new(&record, OWNER);
    let binding = RunBinding {
        id: BINDING.into(),
        thread_id: "thread".into(),
        resource_id: "resource".into(),
        session_id: "session".into(),
    };
    let run = FactoryOpenRun {
        kickoff_id: claim.run_id(),
        binding_id: BINDING.into(),
        role: "work".into(),
        started_by: "actual-user".into(),
        org_id: FIXTURE_ORG.into(),
        factory_project_id: PROJECT.into(),
        work_item_id: WORK.into(),
        work_item_name: Some("Fixture".into()),
        session_id: "session".into(),
        thread_id: "thread".into(),
        branch: "main".into(),
        owner_id: Some(OWNER.into()),
        heartbeat_at: Some(1),
        started_at: Some(1),
    };
    let identity = claim.try_attempt_identity(&run, &binding)?;
    assert_eq!(identity.pending_start_id, PENDING);
    assert_eq!(identity.run_id, claim.run_id());
    assert_eq!(identity.org_id, FIXTURE_ORG);
    assert_eq!(identity.factory_project_id, PROJECT);
    assert_eq!(identity.work_item_id, WORK);
    assert_eq!(identity.attempt_ordinal, 1);
    assert_eq!(identity.lease_owner, OWNER);
    assert_eq!(identity.claim_generation, 1);
    assert_eq!(
        identity.logical_turn_id,
        format!("factory-kickoff:{PENDING}")
    );

    let mut replaced_run = run;
    replaced_run.owner_id = Some("replacement:1:1:550e8400-e29b-41d4-a716-446655440001".into());
    assert_eq!(
        claim.try_attempt_identity(&replaced_run, &binding),
        Err(AttemptIdentityError::RunMismatch),
    );
    Ok(())
}

const FIXTURE_ORG: &str = "outcome-fixture-org";

const PROJECT: &str = "f3300000-0000-4000-8000-000000000001";
const WORK: &str = "f3300000-0000-4000-8000-000000000002";
const CARD: &str = "f3300000-0000-4000-8000-000000000003";
const BINDING: &str = "f3300000-0000-4000-8000-000000000004";
const PENDING: &str = "f3300000-0000-4000-8000-000000000005";
const OWNER: &str = "outcome-test:1:1:550e8400-e29b-41d4-a716-446655440000";

type TestError = Box<dyn std::error::Error + Send + Sync>;

fn smart_author() -> Result<ContractAuthor<'static>, scarlett_runtime::fleet_identity::FleetIdentityError> {
    use scarlett_runtime::fleet_identity::{FleetIdentityError, ProviderIdentity};
    static IDENTITY: std::sync::LazyLock<Result<ProviderIdentity, FleetIdentityError>> =
        std::sync::LazyLock::new(|| ProviderIdentity::new("topapi", "gpt-6.2-sol", None));
    Ok(ContractAuthor { principal: "author", route: IDENTITY.as_ref().map_err(Clone::clone)? })
}

pub(super) async fn seed(storage: &ProjectReads) -> Result<(RunBinding, OutcomeClaim), TestError> {
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
                 VALUES ($1::uuid, 'outcome-fixture-org', 'outcome-fixture-org', 'Fixture', now(), now())",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    super::super::intake_registry::seed_new_project(pool, FIXTURE_ORG, PROJECT).await?;
    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
                 VALUES ($1::uuid, 'outcome-fixture-org', $2, 'Fixture', now(), now())")
        .bind(WORK).bind(PROJECT).execute(pool).await?;
    sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                 stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
                 VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'work', '[\"execute\"]', $4, '{}', '{}',
                         1, 'outcome-fixture-org', now(), now(), now())")
        .bind(CARD).bind(PROJECT).bind(WORK)
        .bind(json!([{"stage":"execute","enteredAt":"2000-01-01T00:00:00.000Z","by":"local"}]))
        .execute(pool).await?;
    sqlx::query("INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
                 VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'work', 'thread', 'resource', 'session', 'main', 'active', now())")
        .bind(BINDING).bind(PROJECT).bind(CARD).execute(pool).await?;
    let binding = RunBinding {
        id: BINDING.to_owned(),
        thread_id: "thread".into(),
        resource_id: "resource".into(),
        session_id: "session".into(),
    };
    sqlx::query(
        "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, kickoff_key,
                 message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at,
                 created_at, updated_at)
                 VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'fixture', 'Build fixture', 'leased', 1, 1,
                         now(), $4, now() + interval '5 minutes', now(), now())",
    )
    .bind(PENDING)
    .bind(PROJECT)
    .bind(BINDING)
    .bind(OWNER)
    .execute(pool)
    .await?;
    let record = PendingStart {
        id: PENDING.into(),
        org_id: FIXTURE_ORG.into(),
        factory_project_id: PROJECT.into(),
        binding_id: BINDING.into(),
        message: Some("Build fixture".into()),
        kickoff_key: "fixture".into(),
        attempts: 1,
    };
    Ok((binding, OutcomeClaim::new(&record, OWNER)))
}

#[tokio::test]
async fn a_card_without_a_board_name_reports_as_a_work_card() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET board=NULL WHERE id=$1::uuid")
        .bind(CARD)
        .execute(pool)
        .await?;
    bump_board_version(pool, FIXTURE_ORG, PROJECT).await?;
    let mut tool = prepare(&storage, &binding, &claim.run_id())
        .await?
        .ok_or("outcome missing")?;
    let args = json!({"outcome":"done","reason":"Completed fixture"});
    assert_eq!(
        tool.execute(&storage, &Feed::default(), &claim, &args)
            .await?["status"],
        "reported"
    );
    let outcome: Value = sqlx::query_scalar(
        "SELECT metadata->'phaseOutcome'->'outcome' FROM factory_board_items WHERE id=$1::uuid",
    )
    .bind(CARD)
    .fetch_one(pool)
    .await?;
    assert_eq!(outcome, "done");
    Ok(())
}

#[tokio::test]
async fn late_report_rejects_expired_and_replaced_claims_but_commits_a_live_claim()
-> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    bump_board_version(pool, FIXTURE_ORG, PROJECT).await?;
    let run_id = claim.run_id();
    let mut tool = prepare(&storage, &binding, &run_id)
        .await?
        .ok_or("outcome missing")?;
    let args = json!({"outcome":"done","reason":"Completed fixture"});
    let snapshot = || {
        sqlx::query_as::<_, (Value, String)>(
        "SELECT to_jsonb(b), v.version FROM factory_board_items b
         JOIN factory_board_versions v ON v.org_id=b.org_id AND v.factory_project_id=b.factory_project_id
         WHERE b.id=$1::uuid",
    ).bind(CARD).fetch_one(pool)
    };
    let before = snapshot().await?;

    let mut reclaim = pool.begin().await?;
    sqlx::query(
        "UPDATE factory_pending_starts SET attempts=2, claim_generation=2,
                 lease_owner='replacement:2:2:550e8400-e29b-41d4-a716-446655440001',
                 lease_expires_at=clock_timestamp() + interval '5 minutes' WHERE id=$1::uuid",
    )
    .bind(PENDING)
    .execute(&mut *reclaim)
    .await?;
    let locked = tool.execute(&storage, &feed, &claim, &args).await;
    assert!(matches!(&locked, Err(error) if error.contains("lock timeout")), "{locked:?}");
    reclaim.commit().await?;
    assert_eq!(snapshot().await?, before);
    assert_eq!(
        tool.execute(&storage, &feed, &claim, &args).await,
        Err("Factory pending-start claim lost".to_owned()),
    );
    assert_eq!(snapshot().await?, before);

    sqlx::query(
        "UPDATE factory_pending_starts SET attempts=1, claim_generation=1,
                 lease_owner=$2, lease_expires_at=clock_timestamp() + interval '5 minutes'
                 WHERE id=$1::uuid",
    )
    .bind(PENDING)
    .bind(OWNER)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE factory_pending_starts SET lease_expires_at='-infinity' WHERE id=$1::uuid")
        .bind(PENDING)
        .execute(pool)
        .await?;
    assert_eq!(
        tool.execute(&storage, &feed, &claim, &args).await,
        Err("Factory pending-start claim lost".to_owned()),
    );
    assert_eq!(snapshot().await?, before);

    sqlx::raw_sql(
        "CREATE FUNCTION expire_claim_at_version_bump() RETURNS trigger LANGUAGE plpgsql AS $$
                    BEGIN UPDATE factory_pending_starts SET lease_expires_at='-infinity'
                        WHERE factory_project_id=NEW.factory_project_id; RETURN NEW; END $$;
                   CREATE TRIGGER expire_claim BEFORE UPDATE ON factory_board_versions
                    FOR EACH ROW EXECUTE FUNCTION expire_claim_at_version_bump()",
    )
    .execute(pool)
    .await?;
    assert_eq!(
        tool.execute(&storage, &feed, &claim, &args).await,
        Err("Factory pending-start claim lost".to_owned()),
    );
    assert_eq!(snapshot().await?, before);
    sqlx::query("DROP TRIGGER expire_claim ON factory_board_versions")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE factory_pending_starts SET lease_expires_at=clock_timestamp() + interval '5 minutes'
                 WHERE id=$1::uuid")
        .bind(PENDING)
        .execute(pool)
        .await?;

    assert_eq!(
        tool.execute(&storage, &feed, &claim, &args).await?["status"],
        "reported"
    );
    let (card, version) = snapshot().await?;
    assert_eq!(card["stages"], json!(["execute"]));
    assert_eq!(card["revision"], 2);
    let report = &card["metadata"]["phaseOutcome"];
    assert_eq!(report["runId"], format!("factory-kickoff:{PENDING}:1"));
    assert_eq!(report["bindingId"], BINDING);
    assert_eq!(report["outcome"], "done");
    assert_eq!(report["reason"], "Completed fixture");
    assert_ne!(version, before.1);
    Ok(())
}

#[tokio::test]
async fn contract_review_requires_a_distinct_principal_and_locks_version() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"planning\"]' WHERE id=$1::uuid").bind(CARD).execute(&storage.pool).await?;
    let mut tool = prepare(&storage, &binding, &claim.run_id()).await?.ok_or("missing planning tool")?;
    let draft = json!({"contract":{"version":1,"state":"draft","clauses":[{"number":1,"requirement":"Adds numbers","kind":{"type":"behavior"}}]},"acceptance_test":"#[test] fn spec_001_example_adds() {} #[test] fn spec_001_property_adds() {}","types":"struct Value;","invariants":"Value is valid"});
    tool.store_contract_draft(&storage, &claim, &draft, smart_author()?).await?;
    let same = json!({"draft":draft,"author":"author","reviewer":"author"});
    assert!(tool.approve_plan(&storage, &feed, &claim, &[], Some(same)).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_clause_contracts WHERE org_id='outcome-fixture-org' AND factory_project_id=$1 AND work_item_id=$2 AND state='accepted'").bind(PROJECT).bind(WORK).fetch_one(&storage.pool).await?;
    assert_eq!(count, 0);
    let reviewed = json!({"draft":draft,"author":"author","reviewer":"reviewer"});
    tool.approve_plan(&storage, &feed, &claim, &[], Some(reviewed)).await?;
    let stored: (String, String, Value) = sqlx::query_as("SELECT c.state,s.reviewer_id,s.draft FROM factory_clause_contracts c JOIN factory_contract_submissions s USING (org_id,factory_project_id,work_item_id,version) WHERE c.org_id='outcome-fixture-org' AND c.factory_project_id=$1 AND c.work_item_id=$2")
        .bind(PROJECT).bind(WORK).fetch_one(&storage.pool).await?;
    assert_eq!(stored, ("accepted".to_owned(), "reviewer".to_owned(), draft));
    assert!(tool.store_contract_draft(&storage, &claim, &json!({"contract":{"version":1},"acceptance_test":"changed"}), smart_author()?).await.is_err());
    Ok(())
}

#[tokio::test]
async fn rejected_contract_cannot_be_approved_and_next_version_can() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"planning\"]' WHERE id=$1::uuid").bind(CARD).execute(&storage.pool).await?;
    let mut tool = prepare(&storage, &binding, &claim.run_id()).await?.ok_or("missing planning tool")?;
    let first = json!({"contract":{"version":1,"state":"draft","clauses":[{"number":1,"requirement":"Old rule","kind":{"type":"behavior"}}]},"acceptance_test":"#[test] fn spec_001_example_old() {} #[test] fn spec_001_property_old() {}","types":"struct Value;","invariants":"old"});
    tool.store_contract_draft(&storage, &claim, &first, smart_author()?).await?;
    tool.reject_contract_draft(&storage, &claim, &first, "author", "reviewer").await?;
    assert!(tool.approve_plan(&storage, &feed, &claim, &[], Some(json!({"draft":first,"author":"author","reviewer":"reviewer"}))).await.is_err());
    let mut second = first.clone();
    second["contract"]["version"] = json!(2);
    second["invariants"] = json!("new");
    tool.store_contract_draft(&storage, &claim, &second, smart_author()?).await?;
    tool.approve_plan(&storage, &feed, &claim, &[], Some(json!({"draft":second,"author":"author","reviewer":"reviewer"}))).await?;
    let rows: Vec<(i32,String,Value)> = sqlx::query_as("SELECT version,decision,draft FROM factory_contract_submissions WHERE org_id='outcome-fixture-org' AND factory_project_id=$1 AND work_item_id=$2 ORDER BY version").bind(PROJECT).bind(WORK).fetch_all(&storage.pool).await?;
    assert_eq!(rows, vec![(1,"rejected".into(),first),(2,"approved".into(),second)]);
    Ok(())
}

#[tokio::test]
async fn concurrent_contract_publications_conflict_on_previous_version() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"planning\"]' WHERE id=$1::uuid").bind(CARD).execute(&storage.pool).await?;
    let mut first = prepare(&storage, &binding, &claim.run_id()).await?.ok_or("missing planning tool")?;
    let mut second = prepare(&storage, &binding, &claim.run_id()).await?.ok_or("missing planning tool")?;
    let draft = |version| json!({"contract":{"version":version,"state":"draft","clauses":[{"number":1,"requirement":"Rule","kind":{"type":"behavior"}}]},"acceptance_test":"#[test] fn spec_001_example_rule() {} #[test] fn spec_001_property_rule() {}","types":"struct Value;","invariants":"valid"});
    let one = draft(1);
    let two = draft(2);
    first.store_contract_draft(&storage, &claim, &one, smart_author()?).await?;
    second.store_contract_draft(&storage, &claim, &two, smart_author()?).await?;
    let (a,b) = tokio::join!(first.approve_plan(&storage, &feed, &claim, &[], Some(json!({"draft":one,"author":"author","reviewer":"reviewer"}))), second.approve_plan(&storage, &feed, &claim, &[], Some(json!({"draft":two,"author":"author","reviewer":"reviewer"}))));
    assert_ne!(a.is_ok(), b.is_ok());
    assert!(a.err().or_else(|| b.err()).is_some_and(|error| error.contains("conflict")));
    let accepted: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_clause_contracts WHERE org_id='outcome-fixture-org' AND factory_project_id=$1 AND work_item_id=$2 AND state='accepted'").bind(PROJECT).bind(WORK).fetch_one(&storage.pool).await?;
    assert_eq!(accepted, 1);
    Ok(())
}

#[tokio::test]
async fn approval_saves_scope_and_splits_large_plans_before_execution() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"planning\"]', stage_history=$1 WHERE id=$2::uuid")
        .bind(json!([{"stage":"planning","enteredAt":"2000-01-01T00:00:00.000Z","by":"local"}]))
        .bind(CARD).execute(&storage.pool).await?;
    let run = claim.run_id();
    let mut tool = prepare(&storage, &binding, &run).await?.ok_or("missing planning tool")?;
    let scope = plan_scope::Scope::parse(&json!({"estimatedChangedLines":512,"estimatedModules":2,"children":[
        {"title":"Parser","description":"Read records","estimatedChangedLines":300,"estimatedModules":2},
        {"title":"Report","description":"Render records","estimatedChangedLines":212,"estimatedModules":1}
    ]}))?;
    tool.approve_scoped_plan(&storage,&feed,&claim,&[],None,Some(scope)).await?;
    assert!(matches!(finish(&storage,&feed,&binding,&run).await,Ok(Finished::Accepted)));
    let parent: (Value,Value) = sqlx::query_as("SELECT stages,metadata FROM factory_board_items WHERE id=$1::uuid")
        .bind(CARD).fetch_one(&storage.pool).await?;
    assert_eq!(parent.0,json!(["planning"]));
    assert_eq!(parent.1["estimatedChangedLines"],512);
    assert_eq!(parent.1["estimatedModules"],2);
    let children: Vec<(String,i32,Value)> = sqlx::query_as("SELECT w.title,(b.metadata->>'estimatedChangedLines')::int,b.metadata
        FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
        WHERE b.parent_board_item_id=$1 AND w.parent_work_item_id=$2 ORDER BY w.title")
        .bind(CARD).bind(WORK).fetch_all(&storage.pool).await?;
    assert_eq!(children.iter().map(|(title, lines, _)| (title.as_str(), *lines)).collect::<Vec<_>>(), [("Parser",300),("Report",212)]);
    for (_, _, tags) in children {
        assert_eq!(tags["discoveredFrom"], CARD);
        assert_eq!(tags["planType"], "unplanned");
        assert_eq!(tags["flowItem"], parent.1.get("flowItem").cloned().unwrap_or_else(|| json!("triage")));
    }
    Ok(())
}

#[tokio::test]
async fn approved_submitted_plan_is_the_planning_exit() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"planning\"]', stage_history=$1 WHERE id=$2::uuid")
        .bind(json!([{"stage":"planning","enteredAt":"2000-01-01T00:00:00.000Z","by":"local"}]))
        .bind(CARD).execute(&storage.pool).await?;
    let run = claim.run_id();
    let mut tool = prepare(&storage, &binding, &run)
        .await?
        .ok_or("planning outcome tool missing")?;
    let bypass = tool
        .execute(
            &storage,
            &feed,
            &claim,
            &json!({"outcome":"advance","reason":"Unreviewed plan"}),
        )
        .await?;
    assert_eq!(bypass["isError"], true);
    tool.phases["planning"]["outcomes"]
        .as_array_mut()
        .ok_or("planning outcomes missing")?
        .push(json!({"key":"custom-ready","label":"Custom ready","to":"execute"}));
    let bypass = tool
        .execute(
            &storage,
            &feed,
            &claim,
            &json!({"outcome":"custom-ready","reason":"Unreviewed plan"}),
        )
        .await?;
    assert_eq!(bypass["isError"], true);
    for (args, reason) in [
        (json!({"outcome":"custom-ready"}), "missing field"),
        (
            json!({"outcome":"custom-ready","reason":" "}),
            "must not be empty",
        ),
        (json!({"outcome":"unknown","reason":"Done"}), "Undeclared"),
    ] {
        let refusal = tool.execute(&storage, &feed, &claim, &args).await?;
        assert_eq!(refusal["isError"], true, "{refusal}");
        assert!(
            refusal["content"]
                .as_str()
                .is_some_and(|text| text.contains(reason)),
            "{refusal}"
        );
    }
    assert!(matches!(
        finish(&storage, &feed, &binding, &run).await,
        Ok(Finished::NoReport)
    ));
    tool.approve_plan(&storage, &feed, &claim, &[], None).await?;
    assert!(matches!(
        finish(&storage, &feed, &binding, &run).await,
        Ok(Finished::Accepted)
    ));
    let (stage, approved_when_submitted): (Value, bool) = sqlx::query_as(
        "SELECT stages, metadata->>'planApprovedAt'=metadata->'phaseExit'->>'at'
         FROM factory_board_items WHERE id=$1::uuid",
    )
    .bind(CARD)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(stage, json!(["execute"]));
    assert!(approved_when_submitted);
    Ok(())
}

#[tokio::test]
async fn ambiguous_submitted_plan_needs_approval_then_lets_the_run_choose() -> Result<(), TestError>
{
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"planning\"]', stage_history=$1 WHERE id=$2::uuid")
        .bind(json!([{"stage":"planning","enteredAt":"2000-01-01T00:00:00.000Z","by":"local"}]))
        .bind(CARD).execute(&storage.pool).await?;
    sqlx::query("UPDATE board_phases SET outcomes=$1, next_phases=next_phases || '[\"pr-review\"]'::jsonb WHERE org_id='outcome-fixture-org' AND factory_project_id=$2 AND board_key='work' AND phase_key='planning'")
        .bind(json!([
            {"key":"implement","label":"Implement","to":"execute"},
            {"key":"check","label":"Review","to":"pr-review"},
            {"key":"rest","label":"Rest","to":"intake"},
            {"key":"done","label":"Done","to":"done"},
            {"key":"cancel","label":"Cancel","to":"canceled"}
        ]))
        .bind(PROJECT).execute(&storage.pool).await?;
    let run = claim.run_id();
    let mut tool = prepare(&storage, &binding, &run)
        .await?
        .ok_or("ambiguous board did not load")?;
    for outcome in ["implement", "check"] {
        assert_eq!(
            tool.execute(
                &storage,
                &feed,
                &claim,
                &json!({"outcome":outcome,"reason":"Not approved"})
            )
            .await?["isError"],
            true
        );
    }
    assert!(matches!(
        finish(&storage, &feed, &binding, &run).await,
        Ok(Finished::NoReport)
    ));
    for outcome in ["rest", "done", "cancel"] {
        assert_eq!(
            tool.execute(
                &storage,
                &feed,
                &claim,
                &json!({"outcome":outcome,"reason":"Non-working destination"})
            )
            .await?["status"],
            "reported"
        );
    }
    sqlx::query(
        "UPDATE factory_board_items SET metadata=metadata-'phaseOutcome' WHERE id=$1::uuid",
    )
    .bind(CARD)
    .execute(&storage.pool)
    .await?;
    tool.approve_plan(&storage, &feed, &claim, &[], None).await?;
    assert!(matches!(
        finish(&storage, &feed, &binding, &run).await,
        Ok(Finished::NoReport)
    ));
    assert_eq!(
        tool.execute(
            &storage,
            &feed,
            &claim,
            &json!({"outcome":"check","reason":"Approved plan chooses review"})
        )
        .await?["status"],
        "reported"
    );
    assert!(matches!(
        finish(&storage, &feed, &binding, &run).await,
        Ok(Finished::Accepted)
    ));
    let stages: Value =
        sqlx::query_scalar("SELECT stages FROM factory_board_items WHERE id=$1::uuid")
            .bind(CARD)
            .fetch_one(&storage.pool)
            .await?;
    assert_eq!(stages, json!(["pr-review"]));
    Ok(())
}

#[tokio::test]
async fn phase_settlement_ignores_a_reset_report_and_commits_version_with_the_move()
-> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    let feed = Feed::default();
    let (binding, claim) = seed(&storage).await?;
    let run_id = claim.run_id();
    let args = json!({"outcome":"done","reason":"Completed fixture"});
    prepare(&storage, &binding, &run_id)
        .await?
        .ok_or("outcome missing")?
        .execute(&storage, &feed, &claim, &args)
        .await?;
    sqlx::query("UPDATE factory_boards SET revision = revision + 1 WHERE org_id='outcome-fixture-org' AND factory_project_id=$1 AND board_key='work'")
        .bind(PROJECT).execute(pool).await?;
    assert!(matches!(
        finish(&storage, &feed, &binding, &run_id).await,
        Ok(Finished::Superseded)
    ));
    let ingress = format!("phase-outcome:{BINDING}:{run_id}");
    assert!(matches!(
        phase_outcome_recorded(&storage, FIXTURE_ORG, PROJECT, &ingress).await,
        Ok(None)
    ));

    prepare(&storage, &binding, &run_id)
        .await?
        .ok_or("outcome missing after reset")?
        .execute(&storage, &feed, &claim, &args)
        .await?;
    let snapshot = || {
        sqlx::query_as::<_, (Value, String, String, i32)>(
        "SELECT b.stages, r.status, v.version, b.revision FROM factory_board_items b
         JOIN factory_run_bindings r ON r.work_item_id=b.id::text
         JOIN factory_board_versions v ON v.org_id=b.org_id AND v.factory_project_id=b.factory_project_id
         WHERE b.id=$1::uuid AND r.id=$2::uuid",
    ).bind(CARD).bind(BINDING).fetch_one(pool)
    };
    let before = snapshot().await?;
    sqlx::raw_sql(
        "CREATE FUNCTION reject_phase_version() RETURNS trigger LANGUAGE plpgsql AS $$
                    BEGIN RAISE EXCEPTION 'reject version bump'; END $$;
                   CREATE TRIGGER reject_phase_version BEFORE UPDATE ON factory_board_versions
                    FOR EACH ROW EXECUTE FUNCTION reject_phase_version()",
    )
    .execute(pool)
    .await?;
    assert!(matches!(
        finish(&storage, &feed, &binding, &run_id).await,
        Err(FinishError::Store(_))
    ));
    assert_eq!(snapshot().await?, before);
    assert!(matches!(
        phase_outcome_recorded(&storage, FIXTURE_ORG, PROJECT, &ingress).await,
        Ok(None)
    ));
    sqlx::query("DROP TRIGGER reject_phase_version ON factory_board_versions")
        .execute(pool)
        .await?;
    assert!(matches!(
        finish(&storage, &feed, &binding, &run_id).await,
        Ok(Finished::Accepted)
    ));
    let (stages, status, version, revision) = snapshot().await?;
    assert_eq!(stages, json!(["done"]));
    assert_eq!(status, "revoked");
    assert_ne!(version, before.2);
    let audits: Vec<(String, String, Value, Value)> = sqlx::query_as(
        "SELECT a.actor_id, a.actor_type, a.metadata, a.targets
         FROM audit_events a JOIN factory_rule_ingress i
           ON i.factory_project_id=a.factory_project_id AND i.result->>'transitionId'=a.metadata->>'transitionId'
         WHERE a.org_id='outcome-fixture-org' AND a.factory_project_id=$1
           AND a.action='factory.work_item.stage_moved' AND i.identity=$2",
    ).bind(PROJECT).bind(&ingress).fetch_all(pool).await?;
    assert_eq!(audits.len(), 1);
    let (actor, kind, metadata, targets) = &audits[0];
    assert_eq!(actor, &format!("agent:{BINDING}"));
    assert_eq!(kind, "agent");
    assert_eq!(targets[0]["id"], CARD);
    assert_eq!(metadata["ingressType"], "agent");
    assert_eq!(metadata["cause"], "phase_outcome");
    assert_eq!(metadata["from"], "execute");
    assert_eq!(metadata["to"], "done");
    assert_eq!(revision, before.3 + 1);
    assert_eq!(metadata["revision"], revision);
    assert!(matches!(
        phase_outcome_recorded(&storage, FIXTURE_ORG, PROJECT, &ingress).await,
        Ok(Some(Finished::Accepted))
    ));
    Ok(())
}

async fn prompt_texts(storage: &ProjectReads) -> Result<Vec<String>, TestError> {
    use scarlett_runtime::pg::controller_turn_messages::TurnScope;
    use scarlett_runtime::turn::thread_history::ThreadHistory;
    let history = scarlett_runtime::turn_pg::history::load_prompt_history(
        &storage.pool,
        TurnScope {
            thread_id: "thread",
            resource_id: "resource",
        },
    )
    .await?;
    Ok(history
        .prompt_messages()
        .map_err(|error| error.to_string())?
        .iter()
        .map(|message| {
            message["content"]
                .as_str()
                .map_or_else(|| message["content"].to_string(), str::to_owned)
        })
        .collect())
}

#[tokio::test]
async fn bound_run_reads_its_phase_and_card_until_the_card_moves_on() -> Result<(), TestError> {
    use super::super::webhooks::authoring::append_run_state;
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    seed(&storage).await?;
    sqlx::query(r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
        VALUES ('thread', 'resource', 'Fixture', '{}', now(), now()), ('chat', 'resource', 'Chat', '{}', now(), now())"#)
        .execute(&storage.pool).await?;

    append_run_state(&storage.pool, "chat", "chat", "resource").await?;
    let unbound: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id='chat'")
            .fetch_one(&storage.pool)
            .await?;
    assert_eq!(unbound, 0);

    append_run_state(&storage.pool, "session", "thread", "resource").await?;
    append_run_state(&storage.pool, "session", "thread", "resource").await?;
    let texts = prompt_texts(&storage).await?;
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].starts_with("<factory-phase "), "{texts:?}");
    assert!(
        texts[0].contains("role=\"work\"") && texts[0].contains("stage=\"execute\""),
        "{texts:?}"
    );
    assert!(
        texts[0].contains("Board phases by part:") && texts[0].contains("Outcomes:"),
        "{texts:?}"
    );
    assert!(texts[1].starts_with("<factory-work-item "), "{texts:?}");

    sqlx::query(
        "UPDATE factory_board_items SET stages='[\"planning\"]', revision=2 WHERE id=$1::uuid",
    )
    .bind(CARD)
    .execute(&storage.pool)
    .await?;
    append_run_state(&storage.pool, "session", "thread", "resource").await?;
    let texts = prompt_texts(&storage).await?;
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(
        texts[2].contains("stage=\"planning\"") && texts[2].contains("submit_plan"),
        "{texts:?}"
    );

    sqlx::query(
        "UPDATE factory_run_bindings SET status='revoked', revoked_at=now() WHERE id=$1::uuid",
    )
    .bind(BINDING)
    .execute(&storage.pool)
    .await?;
    append_run_state(&storage.pool, "session", "thread", "resource").await?;
    append_run_state(&storage.pool, "session", "thread", "resource").await?;
    let texts = prompt_texts(&storage).await?;
    assert_eq!(texts.len(), 5, "{texts:?}");
    assert!(
        texts[4].starts_with("<factory-phase status=\"none\">"),
        "{texts:?}"
    );
    assert!(
        texts[4].contains("no longer works its Factory card"),
        "{texts:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_verdict_sends_the_card_back_to_be_rebuilt_until_a_person_must_decide()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use crate::units::agent_controller::test_support::storage_at;
    use crate::units::turn_review::RecordedVerdict;
    use scarlett_runtime::pg::factory_review_verdict::{
        AcceptanceTestCheck::{Clear, Found, NotAssessed}, AcceptanceTestReview, ReviewVerdict,
        ReviewVerdictError, ReviewVerdictRequest, record_review_verdict,
    };

    const PROJECT: &str = "0e392c0e-b9e6-44c1-aa91-98ca2e8cde90";
    const HEAD: &str = "57706b823971bbff4d1f0362dad9c8a3332e39c0";
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ($1::uuid, 'outcome-fixture-org', 'outcome-fixture-org', 'Reviews', now(), now())",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    crate::units::intake_registry::seed_new_project(pool, FIXTURE_ORG, PROJECT).await?;
    for (number, authored, earlier, approved, stage, rounds) in [
        (11, true, 0, false, "execute", 1),
        (12, true, 1, false, "execute", 2),
        (13, true, 2, false, "execute", 3),
        (16, true, 3, false, "pr-review", 4),
        (14, true, 2, true, "pr-review", 0),
        (15, false, 0, false, "pr-review", 1),
    ] {
                let [card, work, bound, pending] =
            std::array::from_fn(|_| uuid::Uuid::new_v4().to_string());
        sqlx::query(
            "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, 'Reviewed', now(), now())",
        )
        .bind(&work)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                 stages, stage_history, sessions, metadata, revision, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'work', '["pr-review"]',
                 '[{"stage":"pr-review","enteredAt":"2000-01-01T00:00:00Z","by":"local"}]',
                 '{}', $4, 7, 'outcome-fixture-org', now(), now(), now())"#,
        )
        .bind(&card)
        .bind(PROJECT)
        .bind(&work)
        .bind(json!({"openPullRequestNumber":number,"pullRequestHeadSha":HEAD,"reviewRounds":earlier}))
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
                 provider, integration_id, source_type, external_id, state, labels, metadata, role,
                 revision, created_at, updated_at)
             VALUES (gen_random_uuid(), 'outcome-fixture-org', $1, $2, 'github', 'github', 'pull-request', $3,
                 'open', '[]', $4, 'attached', 1, now(), now())",
        )
        .bind(PROJECT)
        .bind(&work)
        .bind(format!("pull-request:{number}"))
        .bind(json!({"githubPullRequestNumber":number,"factoryAuthored":authored}))
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'review', $3, $2, $3, 'main', 'active', now())",
        )
        .bind(&bound)
        .bind(PROJECT)
        .bind(&card)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, claim_generation, available_at,
                 lease_owner, lease_expires_at, created_at, updated_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, $1::text, 'review', 'leased', 1, 1, now(), $4,
                 now() + interval '1 minute', now(), now())",
        )
        .bind(&pending)
        .bind(PROJECT)
        .bind(&bound)
        .bind(OWNER)
        .execute(pool)
        .await?;
        let binding = RunBinding {
            id: bound.clone(),
            session_id: card.clone(),
            thread_id: card.clone(),
            resource_id: PROJECT.into(),
        };
        let claim = OutcomeClaim::new(
            &PendingStart {
                id: pending.clone(),
                org_id: FIXTURE_ORG.into(),
                factory_project_id: PROJECT.into(),
                binding_id: bound.clone(),
                message: Some("review".into()),
                kickoff_key: pending,
                attempts: 1,
            },
            OWNER,
        );
        let run = claim.run_id();
        let feed = Feed::default();
        let mut tool = prepare(&storage, &binding, &run)
            .await?
            .ok_or("the review run cannot move its card")?;
        let rubric = serde_json::from_value(crate::units::turn_review::rubric::fixture(approved))?;
        let discoveries: Vec<_> = serde_json::from_value(json!([
            {"kind":"property_failure","title":"Property fails","evidence":"property seed 47"},
            {"kind":"unsafe_code","title":"Unsafe boundary","evidence":"src/lib.rs:12"},
            {"kind":"allocation","title":"Excess allocation","evidence":"src/lib.rs:24"},
            {"kind":"generator","title":"Strengthen generator","evidence":"missing empty input"},
        ]))?;
        let mut request = ReviewVerdictRequest {
            org_id: FIXTURE_ORG,
            factory_project_id: PROJECT,
            work_item_id: &card,
            binding_id: &bound,
            thread_id: &card,
            resource_id: PROJECT,
            session_id: &card,
            tool_call_id: None,
            verdict: if approved {
                ReviewVerdict::Approve
            } else {
                ReviewVerdict::RequestChanges
            },
            reviewed_head_sha: HEAD,
            reviewed_contract_version: None,
            findings: None,
            rubric: &rubric,
            discoveries: &discoveries,
            acceptance_tests: AcceptanceTestReview {
                weakened: if approved { Clear } else { Found },
                skipped: Clear,
                special_cased: Clear,
            },
        };
        if approved {
            for (weakened, skipped, special_cased) in [
                (Found, Clear, Clear),
                (Clear, Found, Clear),
                (Clear, NotAssessed, Clear),
                (Clear, Clear, Found),
            ] {
                let acceptance_tests = AcceptanceTestReview {
                    weakened,
                    skipped,
                    special_cased,
                };
                let refused = record_review_verdict(
                    pool,
                    ReviewVerdictRequest { acceptance_tests, ..request },
                )
                .await;
                assert!(matches!(refused, Err(ReviewVerdictError::AcceptanceTestsNotClear)));
            }
        }
        if approved {
            let rejected =
                serde_json::from_value(crate::units::turn_review::rubric::fixture(false))?;
            let refusal = record_review_verdict(
                pool,
                ReviewVerdictRequest {
                    rubric: &rejected,
                    ..request
                },
            )
            .await;
            assert!(matches!(refusal, Err(ReviewVerdictError::RubricNotApproved)));
        }
        if approved {
            let clauses = json!([{"number":1,"requirement":"Preserve behavior","kind":{"type":"behavior"}}]);
            let draft = json!({"contract":{"version":1,"clauses":clauses}});
            sqlx::query("UPDATE factory_board_items SET metadata=metadata || $2 WHERE id::text=$1")
                .bind(&card).bind(json!({"language":"rust","clause":1,"hypothesis":"protect behavior","contractVersion":1,"flowItem":"feature","startTier":"cheap"}))
                .execute(pool).await?;
            sqlx::query("UPDATE factory_run_bindings SET locked_contract=$2 WHERE id::text=$1")
                .bind(&bound).bind(json!({"version":1,"clause":1,"hypothesis":"protect behavior","draft":draft}))
                .execute(pool).await?;
            request.reviewed_contract_version = Some(1);
            let refusal = record_review_verdict(pool, request).await;
            assert!(matches!(refusal, Err(ReviewVerdictError::StaleReviewContract)));
            sqlx::query("WITH contract AS (INSERT INTO factory_clause_contracts
                (org_id,factory_project_id,work_item_id,version,state,clauses)
                VALUES ('outcome-fixture-org',$1,$2,1,'accepted',$3))
                INSERT INTO factory_contract_submissions (org_id,factory_project_id,work_item_id,version,
                    author_run_id,author_id,draft,expected_version,decision,reviewer_id)
                VALUES ('outcome-fixture-org',$1,$2,1,'plan','author',$4,0,'approved','reviewer')")
                .bind(PROJECT).bind(&work).bind(&clauses).bind(&draft).execute(pool).await?;
            let outdated = record_review_verdict(pool, ReviewVerdictRequest {
                reviewed_contract_version: Some(2), ..request
            }).await;
            assert!(matches!(outdated, Err(ReviewVerdictError::StaleReviewContract)));
            for hypothesis in ["different hypothesis", "protect behavior"] {
                sqlx::query("UPDATE factory_board_items SET metadata=jsonb_set(metadata,'{hypothesis}',to_jsonb($2::text)) WHERE id::text=$1")
                    .bind(&card).bind(hypothesis).execute(pool).await?;
                if hypothesis == "different hypothesis" {
                    let drifted = record_review_verdict(pool, request).await;
                    assert!(matches!(drifted, Err(ReviewVerdictError::StaleReviewContract)));
                    let verdict: Option<String> = sqlx::query_scalar("SELECT metadata->>'reviewVerdict' FROM factory_board_items WHERE id::text=$1")
                        .bind(&card).fetch_one(pool).await?;
                    assert_eq!(verdict, None);
                }
            }
        }
        let recorded = record_review_verdict(pool, request).await?;
        let filed: Vec<(String, String, String)> = sqlx::query_as("SELECT metadata->>'flowItem',metadata->>'discoveryKind',metadata->>'evidence' FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND parent_board_item_id=$3 ORDER BY metadata->>'flowItem'")
            .bind(FIXTURE_ORG).bind(PROJECT).bind(&card).fetch_all(pool).await?;
        assert_eq!(filed, vec![
            ("debt".into(),"allocation".into(),"src/lib.rs:24".into()),
            ("defect".into(),"property_failure".into(),"property seed 47".into()),
            ("improvement".into(),"generator".into(),"missing empty input".into()),
            ("risk".into(),"unsafe_code".into(),"src/lib.rs:12".into()),
        ]);
        tool.settle_review(
            &storage,
            &feed,
            &claim,
            &RecordedVerdict {
                approved,
                findings: "src/lib.rs:4 is missing".into(),
                card_revision: recorded.card_revision,
            },
        )
        .await?;
        let finished = finish(&storage, &feed, &binding, &run)
            .await
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(matches!(finished, Finished::Accepted), stage == "execute");
        let (stages, metadata): (Value, Value) =
            sqlx::query_as("SELECT stages, metadata FROM factory_board_items WHERE id = $1::uuid")
                .bind(&card)
                .fetch_one(pool)
                .await?;
        assert_eq!(stages, json!([stage]), "pull request {number}");
        assert_eq!(metadata["reviewRounds"], rounds);
        assert_eq!(metadata["finalSmartEscalation"], !approved && rounds == 3);
        if number == 13 {
            assert_eq!(scarlett_runtime::pg::difficulty_routing::work_item_difficulty(pool, FIXTURE_ORG, PROJECT, &card).await?,
                Some(scarlett_runtime::pg::difficulty_routing::Difficulty::Hard));
        }
        assert_eq!(metadata["reviewRubric"]["exact_scope"]["yes"], approved);
        assert_eq!(
            metadata["reviewRubric"]["exact_scope"]["reason"],
            "Compared the limit with the contract."
        );
        assert_eq!(metadata["reviewFindings"], "src/lib.rs:4 is missing");
        let weakened = if approved { "clear" } else { "found" };
        assert_eq!(
            metadata["reviewAcceptanceTests"],
            json!({"weakened":weakened,"skipped":"clear","specialCased":"clear"})
        );
    }
    Ok(())
}

#[tokio::test]
async fn finish_requires_a_verdict_on_the_current_head() -> Result<(), TestError> {
    const HEAD: &str = "57706b823971bbff4d1f0362dad9c8a3332e39c0";
    const OLD_HEAD: &str = "1111111111111111111111111111111111111111";
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ($1::uuid, 'outcome-fixture-org', 'outcome-fixture-org', 'Reviews', now(), now())",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    crate::units::intake_registry::seed_new_project(pool, FIXTURE_ORG, PROJECT).await?;
    // (reviewedHeadSha, outcome, expected disposition, expected stage) —
    // missing and stale verdicts must not move the card; a verdict on the
    // current head finalizes, and explicit human escalation to a resting
    // phase still moves it. `done` is not exempt.
    for (reviewed, outcome, expected_finished, expected) in [
        (Option::<&str>::None, "done", "superseded", "pr-review"),
        (Some(OLD_HEAD), "done", "superseded", "pr-review"),
        (Some(HEAD), "done", "accepted", "done"),
        (Option::<&str>::None, "intake", "accepted", "intake"),
    ] {
        let [card, work, bound, pending] =
            std::array::from_fn(|_| uuid::Uuid::new_v4().to_string());
        let mut metadata = json!({"openPullRequestNumber": 21, "pullRequestHeadSha": HEAD});
        if let Some(reviewed) = reviewed {
            metadata["reviewedHeadSha"] = json!(reviewed);
        }
        sqlx::query(
            "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, 'Reviewed', now(), now())",
        )
        .bind(&work)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                 stages, stage_history, sessions, metadata, revision, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'work', '["pr-review"]',
                 '[{"stage":"pr-review","enteredAt":"2000-01-01T00:00:00Z","by":"local"}]',
                 '{}', $4, 1, 'outcome-fixture-org', now(), now(), now())"#,
        )
        .bind(&card)
        .bind(PROJECT)
        .bind(&work)
        .bind(metadata)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'review', $3, $2, $3, 'main', 'active', now())",
        )
        .bind(&bound)
        .bind(PROJECT)
        .bind(&card)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, claim_generation, available_at,
                 lease_owner, lease_expires_at, created_at, updated_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, $1::text, 'review', 'leased', 1, 1, now(), $4,
                 now() + interval '1 minute', now(), now())",
        )
        .bind(&pending)
        .bind(PROJECT)
        .bind(&bound)
        .bind(OWNER)
        .execute(pool)
        .await?;
        let binding = RunBinding {
            id: bound.clone(),
            session_id: card.clone(),
            thread_id: card.clone(),
            resource_id: PROJECT.into(),
        };
        let claim = OutcomeClaim::new(
            &PendingStart {
                id: pending.clone(),
                org_id: FIXTURE_ORG.into(),
                factory_project_id: PROJECT.into(),
                binding_id: bound.clone(),
                message: Some("review".into()),
                kickoff_key: pending,
                attempts: 1,
            },
            OWNER,
        );
        let run = claim.run_id();
        let feed = Feed::default();
        let mut tool = prepare(&storage, &binding, &run)
            .await?
            .ok_or("the review run cannot move its card")?;
        tool.execute(
            &storage,
            &feed,
            &claim,
            &json!({"outcome": outcome, "reason": "Reviewed"}),
        )
        .await?;
        let finished = finish(&storage, &feed, &binding, &run)
            .await
            .map_err(|error| format!("{error:?}"))?;
        let actual = match finished {
            Finished::Accepted => "accepted",
            Finished::NoReport => "no-report",
            Finished::Superseded => "superseded",
        };
        assert_eq!(
            actual, expected_finished,
            "reviewed={reviewed:?} outcome={outcome}"
        );
        let stages: Value =
            sqlx::query_scalar("SELECT stages FROM factory_board_items WHERE id = $1::uuid")
                .bind(&card)
                .fetch_one(pool)
                .await?;
        assert_eq!(stages, json!([expected]));
    }
    Ok(())
}

#[tokio::test]
async fn finish_without_report_requires_a_current_head_verdict() -> Result<(), TestError> {
    const HEAD: &str = "57706b823971bbff4d1f0362dad9c8a3332e39c0";
    const OLD_HEAD: &str = "1111111111111111111111111111111111111111";
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ($1::uuid, 'outcome-fixture-org', 'outcome-fixture-org', 'Reviews', now(), now())",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    crate::units::intake_registry::seed_new_project(pool, FIXTURE_ORG, PROJECT).await?;
    // No report at all: finish never advances the card; the turn itself
    // is failed at controller completion when no current-head verdict
    // was recorded (see agents/controller-turn.rs).
    for (reviewed, expected) in [
        (Option::<&str>::None, "no-report"),
        (Some(OLD_HEAD), "no-report"),
        (Some(HEAD), "no-report"),
    ] {
        let [card, work, bound, pending] =
            std::array::from_fn(|_| uuid::Uuid::new_v4().to_string());
        let mut metadata = json!({"openPullRequestNumber": 22, "pullRequestHeadSha": HEAD});
        if let Some(reviewed) = reviewed {
            metadata["reviewedHeadSha"] = json!(reviewed);
        }
        sqlx::query(
            "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, 'Reviewed', now(), now())",
        )
        .bind(&work)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                 stages, stage_history, sessions, metadata, revision, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'work', '["pr-review"]',
                 '[{"stage":"pr-review","enteredAt":"2000-01-01T00:00:00Z","by":"local"}]',
                 '{}', $4, 1, 'outcome-fixture-org', now(), now(), now())"#,
        )
        .bind(&card)
        .bind(PROJECT)
        .bind(&work)
        .bind(metadata)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, 'review', $3, $2, $3, 'main', 'active', now())",
        )
        .bind(&bound)
        .bind(PROJECT)
        .bind(&card)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, claim_generation, available_at,
                 lease_owner, lease_expires_at, created_at, updated_at)
             VALUES ($1::uuid, 'outcome-fixture-org', $2, $3, $1::text, 'review', 'leased', 1, 1, now(), $4,
                 now() + interval '1 minute', now(), now())",
        )
        .bind(&pending)
        .bind(PROJECT)
        .bind(&bound)
        .bind(OWNER)
        .execute(pool)
        .await?;
        let binding = RunBinding {
            id: bound.clone(),
            session_id: card.clone(),
            thread_id: card.clone(),
            resource_id: PROJECT.into(),
        };
        let claim = OutcomeClaim::new(
            &PendingStart {
                id: pending.clone(),
                org_id: FIXTURE_ORG.into(),
                factory_project_id: PROJECT.into(),
                binding_id: bound.clone(),
                message: Some("review".into()),
                kickoff_key: pending,
                attempts: 1,
            },
            OWNER,
        );
        let finished = finish(&storage, &Feed::default(), &binding, &claim.run_id())
            .await
            .map_err(|error| format!("{error:?}"))?;
        let actual = match finished {
            Finished::Accepted => "accepted",
            Finished::NoReport => "no-report",
            Finished::Superseded => "superseded",
        };
        assert_eq!(actual, expected, "reviewed={reviewed:?}");
        let stages: Value =
            sqlx::query_scalar("SELECT stages FROM factory_board_items WHERE id = $1::uuid")
                .bind(&card)
                .fetch_one(pool)
                .await?;
        assert_eq!(stages, json!(["pr-review"]));
    }
    Ok(())
}

#[tokio::test]
async fn a_new_pull_request_clears_the_verdict_of_the_one_it_replaces() -> Result<(), TestError> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let (binding, claim) = seed(&storage).await?;
    let pool = &storage.pool;
    const OLD: &str = "57706b823971bbff4d1f0362dad9c8a3332e39c0";
    sqlx::query("UPDATE factory_board_items SET metadata=$1, revision=3 WHERE id=$2::uuid")
        .bind(json!({
            "openPullRequestNumber":11,"pullRequestHeadSha":OLD,
            "reviewVerdict":"request changes","reviewedHeadSha":OLD,
            "reviewedPullRequestNumber":11,"reviewedAt":"2000-01-01T00:00:00.000Z",
            "reviewFindings":"src/lib.rs:4 is missing","reviewRounds":1,
            "reviewAcceptanceTests":{"weakened":"found","skipped":"clear","specialCased":"clear"},
            "reviewRubric":crate::units::turn_review::rubric::fixture(false)
        }))
        .bind(CARD)
        .execute(pool)
        .await?;
    for (external, number) in [
        ("pull-request:github:900:pull-request:11", 11i64),
        ("pull-request:github:900:pull-request:12", 12),
    ] {
        sqlx::query(
            "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
                 provider, integration_id, source_type, external_id, state, labels, metadata, role,
                 revision, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'github', 'github', 'pull-request', $3,
                 'open', '[]', $4, 'attached', 1, now(), now())",
        )
        .bind(PROJECT)
        .bind(WORK)
        .bind(external)
        .bind(json!({"githubRepositoryId":900,"githubPullRequestNumber":number,"factoryAuthored":true,"state":"open"}))
        .execute(pool)
        .await?;
    }
    let run_id = claim.run_id();
    let mut tool = prepare(&storage, &binding, &run_id)
        .await?
        .ok_or("outcome tool missing")?;
    let pull = PullRequest {
        url: "https://github.com/o/r/pull/12".into(),
        number: 12,
        repository_id: Some(900),
    };
    tool.attach_pull_request(&storage, &Feed::default(), &claim, &pull, "main", &"b".repeat(40))
        .await?;
    let metadata: Value =
        sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE id=$1::uuid")
            .bind(CARD)
            .fetch_one(pool)
            .await?;
    assert_eq!(metadata["openPullRequestNumber"], 12);
    assert_eq!(metadata["reviewVerdict"], Value::Null);
    assert_eq!(metadata["reviewedHeadSha"], Value::Null);
    assert_eq!(metadata["reviewedPullRequestNumber"], Value::Null);
    assert_eq!(metadata["reviewedAt"], Value::Null);
    assert_eq!(metadata["reviewFindings"], Value::Null);
    assert_eq!(metadata["reviewAcceptanceTests"], Value::Null);
    assert_eq!(metadata["reviewRubric"], Value::Null);
    assert_eq!(metadata["reviewRounds"], 1);
    Ok(())
}
