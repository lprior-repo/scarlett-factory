use super::*;

#[tokio::test]
async fn two_flips_stop_retries_and_record_the_repair_plan() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let mut owner = OWNER.to_owned();
    for attempt in 1..=3 {
        if attempt > 1 {
            owner = fixture.claim(attempt).await?;
            assert_eq!(fixture.recover(&owner).await?, Recovery::Start);
            let mut run = fixture.run();
            run.owner_id = Some(owner.clone());
            fixture.attempt(&owner).open(&fixture.pool, &run, RESUMED, None).await?;
        }
        sqlx::query("INSERT INTO factory_gate_observations
            (org_id,project_id,task_id,generation,worker_id,request_id,repository,package,sensor,passed)
            VALUES ('local','p1',$1::uuid,$2,$3,gen_random_uuid(),'repo','pkg','test:round_trip',$4)")
            .bind(ID).bind(fixture.claim_generation).bind(&owner).bind(attempt == 2)
            .execute(&fixture.pool).await?;
        let claim = fixture.attempt(&owner);
        let end = RunEnd { failure: Some(FailureClass::ModelCapability), ..bare_end(RunOutcome::Error) };
        claim.stage_completion(&fixture.pool, &claim.run_id(), RESUMED+1, &end).await?.commit().await?;
        assert_eq!(fixture.recover(&owner).await?, Recovery::Settled);
        let state: (String,String,bool) = sqlx::query_as("SELECT p.status,a.action,a.terminal FROM factory_pending_starts p
            JOIN factory_quality_actions a ON a.org_id=p.org_id AND a.project_id=p.factory_project_id
             AND a.task_id=p.id AND a.generation=p.claim_generation WHERE p.id=$1::uuid")
            .bind(ID).fetch_one(&fixture.pool).await?;
        if attempt < 3 {
            assert_eq!(state, ("retry".into(),"repair_clause".into(),false));
        } else {
            assert_eq!(state, ("failed".into(),"shrink_or_change_approach".into(),true));
            let cause: String = sqlx::query_scalar("SELECT cause FROM factory_station_escalations WHERE run_id=$1")
                .bind(claim.run_id()).fetch_one(&fixture.pool).await?;
            assert_eq!(cause,"test_oscillation");
        }
    }
    Ok(())
}


#[tokio::test]
async fn identical_tree_and_diagnostic_stop_but_changed_diagnostic_retries() -> TestResult {
    for (second, expected) in [("a", "failed"), ("b", "retry")] {
        let mut fixture = Fixture::start().await?;
        let mut owner = OWNER.to_owned();
        for attempt in 1..=2 {
            if attempt == 2 {
                owner = fixture.claim(attempt).await?;
                assert_eq!(fixture.recover(&owner).await?, Recovery::Start);
                let mut run = fixture.run();
                run.owner_id = Some(owner.clone());
                let note = retry_evidence::feedback(&fixture.pool, &fixture.record, &run).await?
                    .ok_or("missing diagnostic")?;
                let message: Value = serde_json::from_str(&note)?;
                assert_eq!(message["code"], "verification_failed");
                assert_eq!(message["tree"], TREE);
                assert!(!note.contains("private fixture"));
                fixture.attempt(&owner).open(&fixture.pool, &run, RESUMED, None).await?;
            }
            sqlx::query("INSERT INTO factory_verification_rejections
                (id,category,code,message,task_id,generation,worker_id,tree,diagnostic_digest,created_at)
                VALUES (gen_random_uuid(),'verification','verification_failed','private fixture',
                    $1::uuid,$2,$3,$4,$5,now())")
                .bind(ID).bind(fixture.claim_generation).bind(&owner).bind(TREE)
                .bind(if attempt == 1 { "a" } else { second }.repeat(64)).execute(&fixture.pool).await?;
            let claim = fixture.attempt(&owner);
            claim.stage_completion(&fixture.pool, &claim.run_id(), RESUMED + 1,
                &bare_end(RunOutcome::Complete)).await?.commit().await?;
            assert_eq!(fixture.recover(&owner).await?, Recovery::Settled);
        }
        assert_eq!(fixture.pending().await?.0, expected);
    }
    Ok(())
}

#[tokio::test]
async fn a_mid_environment_failure_files_one_improvement_and_requeues_original() -> TestResult {
    use scarlett_runtime::pg::difficulty_routing::retry_escalation;
    let mut fixture = Fixture::start().await?;
    fixture.stage(bare_end(RunOutcome::Error)).await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    let owner = fixture.claim(2).await?;
    assert_eq!(fixture.recover(&owner).await?, Recovery::Start);
    let mut run = fixture.run();
    run.owner_id = Some(owner.clone());
    let card = uuid::Uuid::new_v4().to_string();
    run.work_item_id = card.clone();
    sqlx::query("UPDATE factory_run_bindings SET work_item_id=$1 WHERE id=$2::uuid")
        .bind(&card).bind(BINDING).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind)
                 VALUES (gen_random_uuid(),'local','p1','work','inbox',0,'Inbox','resting')")
        .execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,
                 stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
                 VALUES ($1::uuid,'local','p1','work1','work','[\"execute\"]','[]','{}',$2,'local',now(),now(),now())")
        .bind(&card).bind(json!({"objectiveId":"repair-latency"})).execute(&fixture.pool).await?;
    let claim = fixture.attempt(&owner);
    claim.open(&fixture.pool, &run, RESUMED, Some(mid_audit())).await?;
    let end = RunEnd { failure: Some(FailureClass::EnvFailure), ..bare_end(RunOutcome::Error) };
    claim.stage_completion(&fixture.pool, &run.kickoff_id, RESUMED + 1, &end).await?.commit().await?;
    assert_eq!(fixture.recover(&owner).await?, Recovery::Settled);
    let status: String = sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE id=$1::uuid")
        .bind(ID).fetch_one(&fixture.pool).await?;
    let improvements: Vec<(Value, String, String)> = sqlx::query_as(
        "SELECT b.stages,b.metadata->>'failureClass',w.parent_work_item_id
         FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
         WHERE b.parent_board_item_id=$1 AND b.metadata->>'sourceRun'=$2",
    ).bind(&card).bind(&run.kickoff_id).fetch_all(&fixture.pool).await?;
    assert_eq!(improvements, vec![(json!(["inbox"]), "env_failure".into(), "work1".into())]);
    assert_eq!(status, "retry");
    assert_eq!(retry_escalation(&fixture.pool, &run, &kickoff_run_id(ID, 3)).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_failed_mid_attempt_routes_the_same_claim_to_smart() -> TestResult {
    use scarlett_runtime::pg::difficulty_routing::{Difficulty, retry_escalation};
    let mut fixture = Fixture::start().await?;
    fixture.stage(RunEnd { failure: Some(FailureClass::MissingContext), ..bare_end(RunOutcome::Error) }).await?;
    assert_eq!(fixture.recover(OWNER).await?, Recovery::Settled);
    let owner = fixture.claim(2).await?;
    assert_eq!(fixture.recover(&owner).await?, Recovery::Start);
    let mut run = fixture.run();
    run.owner_id = Some(owner.clone());
    assert_eq!(retry_escalation(&fixture.pool, &run, &run.kickoff_id).await?, None);
    let claim = fixture.attempt(&owner);
    claim.open(&fixture.pool, &run, RESUMED, Some(mid_audit())).await?;
    let end = RunEnd { failure: Some(FailureClass::ContractWrong), ..bare_end(RunOutcome::Error) };
    claim.stage_completion(&fixture.pool, &run.kickoff_id, RESUMED + 1, &end).await?.commit().await?;
    assert_eq!(fixture.recover(&owner).await?, Recovery::Settled);
    let next_id = kickoff_run_id(ID, 3);
    assert_eq!(retry_escalation(&fixture.pool, &run, &next_id).await?, Some(Difficulty::Hard));
    run.binding_id = "unrelated".into();
    assert_eq!(retry_escalation(&fixture.pool, &run, &next_id).await?, None);
    Ok(())
}

#[tokio::test]
async fn identical_holdout_evidence_stops_retry_and_only_exposes_the_clause() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let mut owner = OWNER.to_owned();
    for attempt in 1..=2 {
        if attempt == 2 {
            owner = fixture.claim(attempt).await?;
            assert_eq!(fixture.recover(&owner).await?, Recovery::Start);
            let mut run = fixture.run();
            run.owner_id = Some(owner.clone());
            assert_eq!(
                retry_evidence::feedback(&fixture.pool, &fixture.record, &run).await?.as_deref(),
                Some("Failed private clause: latency"),
            );
            fixture.attempt(&owner).open(&fixture.pool, &run, RESUMED, None).await?;
        }
        sqlx::query("INSERT INTO factory_verification_rejections
            (id,category,code,message,task_id,generation,worker_id,tree,clause,created_at)
            VALUES (gen_random_uuid(),'verification','holdout_failed','private diagnostic',
                    $1::uuid,$2,$3,$4,'latency',now())")
            .bind(ID).bind(fixture.claim_generation).bind(&owner).bind(TREE)
            .execute(&fixture.pool).await?;
        let claim = fixture.attempt(&owner);
        claim.stage_completion(&fixture.pool, &claim.run_id(), RESUMED + 1,
            &bare_end(RunOutcome::Complete)).await?.commit().await?;
        assert_eq!(fixture.recover(&owner).await?, Recovery::Settled);
        let (state, feedback): (String, String) = sqlx::query_as(
            "SELECT status,last_error FROM factory_pending_starts WHERE id=$1::uuid")
            .bind(ID).fetch_one(&fixture.pool).await?;
        assert_eq!(state, if attempt == 1 { "retry" } else { "failed" });
        assert_eq!(feedback, "latency");
        let escalations: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT cause,failed_clause FROM factory_station_escalations WHERE pending_start_id=$1::uuid",
        ).bind(ID).fetch_all(&fixture.pool).await?;
        if attempt == 1 {
            assert!(escalations.is_empty());
        } else {
            assert_eq!(escalations, vec![("repeated_evidence".into(), Some("latency".into()))]);
            let evidence: serde_json::Value = sqlx::query_scalar(
                "SELECT evidence FROM factory_station_escalations WHERE pending_start_id=$1::uuid",
            ).bind(ID).fetch_one(&fixture.pool).await?;
            assert_eq!(evidence, json!([
                {"runId": FIRST, "attempt": 1, "failureClass": "model_capability"},
                {"runId": claim.run_id(), "attempt": 2, "failureClass": "model_capability"}
            ]));
            assert!(!evidence.to_string().contains("private diagnostic"));
        }
    }
    Ok(())
}
