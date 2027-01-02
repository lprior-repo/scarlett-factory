use super::*;
use scarlett_core::clarity::{Choice, Command, Conversation, Draft, Effect, Inquiry, QUESTIONS, Resolution, Session, Task, Topic};
use scarlett_core::contracts::open_decisions::DecisionKind;
use scarlett_runtime::pg::factory_dispatch_leases::{DecisionClaim, LeaseClaim, claim_supported_decisions};

const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER: &str = "00000000-0000-4000-8000-000000000001";
const ID: &str = "abc90000-0000-4000-8000-000000000001";

fn draft() -> Draft {
    let mut answers: std::collections::BTreeMap<_,_> = QUESTIONS.into_iter()
        .map(|(topic, label, _)| (topic, format!("Confirmed {label}"))).collect();
    answers.insert(Topic::Goal, "Reject the duplicate payment".into());
    let task = |requirement: &str, test: &str| Task {
        requirement: requirement.into(), package: "ledger".into(), test: test.into(), ..Task::default()
    };
    let mut first = task("Ignore a replay", "payments::idempotent");
    first.choice = Some(Choice { kind:DecisionKind::Conflict, question:"How long to remember a payment?".into(),
        default:"One day".into(), effect:Effect::Behavior });
    let mut second = task("Display the balance", "accounts::balance");
    second.choice = Some(Choice { kind:DecisionKind::Assumption, question:"Name for the internal counter?".into(),
        default:"balance".into(), effect:Effect::Routine });
    let mut third = task("Notify after settlement", "payments::通知");
    third.test = "payments::notification".into();
    third.depends_on = vec![1];
    Draft { answers, private_notes:"private discovery notes".into(), tasks:vec![first,second,third], unattended:true }
}

async fn request(router: &Router, project: &str, command: Option<Command>, expected: StatusCode) -> TestResult<Value> {
    let path = format!("/web/factory/projects/{project}/interviews?interview={ID}");
    let method = if command.is_some() { Method::POST } else { Method::GET };
    let (status, headers, bytes) = raw_project(router, method, &path, Some(project), command.map(serde_json::to_value).transpose()?).await?;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    if status.is_success() {
        assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("missing cache protection")?, "private, no-store");
    }
    Ok(serde_json::from_slice(&bytes)?)
}

async fn session(router: &Router, command: Option<Command>) -> TestResult<Session> {
    let view: Conversation = serde_json::from_value(request(router, PROJECT, command, StatusCode::OK).await?)?;
    view.sessions.into_iter().find(|s| s.id == ID).ok_or_else(|| "missing resumed interview".into())
}

async fn claim(pool: &sqlx::PgPool) -> TestResult<Vec<String>> {
    let now: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000)::bigint").fetch_one(pool).await?;
    let lease = LeaseClaim { owner_id:"clarity-test", now_ms:now + 1000, lease_expires_at_ms:now + 120_000, limit:32 };
    let rows = claim_supported_decisions(pool, DecisionClaim { lease, lane:None }, Some("local")).await?;
    Ok(rows.into_iter().filter(|r| r.factory_project_id == PROJECT).filter_map(|r| r.work_item_id).collect())
}

#[tokio::test]
async fn resume_correct_approve_replay_and_release_only_the_answered_work() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut initial = draft();
    initial.answers.insert(Topic::Goal, "wrong transcript".into());
    session(&router, Some(Command::Save { id:ID.into(), revision:0, draft:initial })).await?;
    let saved = session(&router, None).await?;
    assert_eq!(saved.draft.answers.get(&Topic::Goal).map(String::as_str), Some("wrong transcript"));
    assert!(saved.readback.is_none());
    request(&router, PROJECT, Some(Command::Approve { id:ID.into(), revision:1 }), StatusCode::CONFLICT).await?;
    let review = session(&router, Some(Command::Review { id:ID.into(), revision:saved.revision, draft:draft() })).await?;
    assert!(review.links.is_empty());
    let readback = review.readback.ok_or("missing readback")?;
    assert!(readback.contract.clauses.iter().any(|c| c.requirement == "Goal: Reject the duplicate payment"));
    request(&router, PROJECT, Some(Command::Approve { id:ID.into(), revision:saved.revision }), StatusCode::CONFLICT).await?;
    let approve = Command::Approve { id:ID.into(), revision:review.revision };
    let approved = session(&router, Some(approve.clone())).await?;
    assert_eq!(session(&router, Some(approve)).await?, approved);
    let [first, second, third] = approved.links.as_slice() else { return Err("expected three linked items".into()) };
    assert!(first.waiting && !second.waiting && third.waiting);
    assert_eq!(claim(&fx.pool).await?, [second.card.clone()]);
    let worker: Vec<(String, Value)> = sqlx::query_as("SELECT w.description,c.metadata FROM factory_work_items w
        JOIN factory_board_items c ON c.org_id=w.org_id AND c.factory_project_id=w.factory_project_id AND c.work_item_id=w.id::text
        WHERE w.org_id='local' AND w.factory_project_id=$1 AND c.metadata->>'interviewId'=$2 ORDER BY c.metadata->>'clauseNumber' LIMIT 4")
        .bind(PROJECT).bind(ID).fetch_all(&fx.pool).await?;
    assert_eq!(worker.len(), 3);
    for (description, metadata) in &worker {
        for forbidden in ["private discovery notes", "wrong transcript"] {
            assert!(!metadata.to_string().contains(forbidden) && !description.contains(forbidden));
        }
        assert!(description.contains("Reject the duplicate payment"));
    }
    let (_, first_meta) = worker.first().ok_or("no work")?;
    assert_eq!(first_meta["executableSpec"]["target"], "payments::idempotent");
    assert_eq!(first_meta["openDecisions"][0]["workItemId"], first.card);
    assert_eq!(first_meta["openDecisions"][0]["status"], "needs_owner");
    assert!(approved.decisions.iter().any(|d| matches!(&d.resolution, Resolution::Defaulted { answer, .. } if answer == "balance")));
    let answer = |answer:&str| Command::Answer { id:ID.into(), revision:approved.revision, decision:"choice-1".into(), answer:answer.into() };
    request(&router, PROJECT, Some(answer("  ")), StatusCode::BAD_REQUEST).await?;
    assert!(claim(&fx.pool).await?.is_empty());
    let answered = session(&router, Some(answer("One week"))).await?;
    let spec = answered.readback.as_ref().ok_or("no approved contract")?;
    assert_eq!(spec.contract.state, scarlett_core::contract_clauses::ContractState::Accepted);
    assert!(spec.contract.clauses.last().is_some_and(|c| c.requirement.ends_with(": One week")));
    assert_eq!(claim(&fx.pool).await?, [first.card.clone()]);
    request(&router, PROJECT, Some(answer("One month")), StatusCode::CONFLICT).await?;
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,costs_complete,landed_at)
        VALUES ('local',$1,$2,gen_random_uuid(),repeat('a',40),1,true,now())")
        .bind(PROJECT).bind(&first.work_item).execute(&fx.pool).await?;
    assert_eq!(claim(&fx.pool).await?, [third.card.clone()]);
    let choice = Choice { kind:DecisionKind::EnvDependency, question:"Which settlement API?".into(), default:"Local".into(), effect:Effect::Api };
    let discovered = session(&router, Some(Command::Discover { id:ID.into(), revision:answered.revision, clause:1, choice })).await?;
    let escape = discovered.decisions.iter().find(|d| d.escape).ok_or("no escape recorded")?;
    let stored: (String,String) = sqlx::query_as("SELECT card_id,decision_id FROM factory_decision_escapes
        WHERE org_id='local' AND factory_project_id=$1 AND work_item_id=$2")
        .bind(PROJECT).bind(&first.work_item).fetch_one(&fx.pool).await?;
    assert_eq!(stored, (first.card.clone(), escape.id.clone()));
    Ok(())
}

#[tokio::test]
async fn owner_updates_follow_current_permissions_without_copying_interviews() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut manual = draft();
    manual.unattended = false;
    let review = session(&router, Some(Command::Review { id:ID.into(), revision:0, draft:manual })).await?;
    let accepted = session(&router, Some(Command::Approve { id:ID.into(), revision:review.revision })).await?;
    let first = accepted.links.first().ok_or("missing work")?;
    let ask = Command::Ask { topic:Inquiry::Needed };
    let view: Conversation = serde_json::from_value(request(&router, OTHER, Some(ask), StatusCode::OK).await?)?;
    assert!(view.sessions.is_empty());
    let message = view.messages.first().ok_or("missing owner prompt")?;
    assert!(message.links.iter().any(|u| u.project == PROJECT && u.card == first.card && u.status == "Needs owner"));
    assert!(!message.links.iter().any(|u| u.title == "Display the balance"));
    let resumed: Conversation = serde_json::from_value(request(&router, PROJECT, None, StatusCode::OK).await?)?;
    assert_eq!(resumed.messages.first(), Some(message));
    sqlx::query("UPDATE projects SET created_by='another-owner' WHERE org_id='local' AND id=$1::uuid")
        .bind(PROJECT).execute(&fx.pool).await?;
    request(&router, PROJECT, None, StatusCode::NOT_FOUND).await?;
    let restricted = request(&router, OTHER, None, StatusCode::OK).await?.to_string();
    assert!(!restricted.contains(&first.card) && !restricted.contains("private discovery notes"));
    Ok(())
}
