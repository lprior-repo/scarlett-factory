use super::*;
use super::super::{AuthorizedTools, ReauthorizingProvider, RouteAuthorization, TurnTools, WallClock, UuidIds, interactive, repository, tool_permissions};
use super::super::tests::{RoleTestResult, ensure_thread, role_fixture_git, storage_at};
use scarlett_runtime::{
    run_start::{checkout::{PublicationLease, provision}, session::RunBinding},
    sandbox::AllowedRoots,
    turn::{approval_park::ApprovalHub, sandbox_tool_runner::{RUN_CARGO_TEST, SandboxToolRunner}},
    turn_pg::{PgTurnRowSink, TurnStoreScope},
};
use std::{fs, path::Path, process::Command};

const CHILD: &str = "SCARLETT_REPAIR_TEST_ROOT";
const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const BINDING: &str = "a1000000-0000-4000-8000-000000000002";
const PENDING: &str = "a1000000-0000-4000-8000-000000000003";
const OWNER: &str = "repair:1:1:550e8400-e29b-41d4-a716-446655440000";
const RUN: &str = "bounded-repair-run";
const THREAD: &str = "bounded-repair-thread";
const PACKAGE: &str = "repair_fixture";
const INITIAL: &str = "#[test]\nfn bounded() { assert_eq!(1, 0, \"initial failure\"); }\n";
const REPAIR: &str = "#[test]\nfn bounded() { assert_eq!(2, 0, \"last repair failure\"); }\n";
const PASS: &str = "#[test]\nfn bounded() { assert_eq!(0, 0); }\n";
const BASE: &str = "#[test]\nfn bounded() { assert_eq!(3, 0, \"baseline\"); }\n";

#[tokio::test]
async fn last_failed_repair_retains_the_checked_tree_and_cannot_edit_again() -> RoleTestResult {
    if let Some(root) = std::env::var_os(CHILD) {
        return exercise(Path::new(&root)).await;
    }
    let root = tempfile::tempdir()?;
    let source = root.path().join("source");
    let mirror = root.path().join("mirror.git");
    fs::create_dir(&source)?;
    fs::create_dir(source.join("src"))?;
    fs::write(source.join("Cargo.toml"), "[package]\nname = 'repair_fixture'\nversion = '0.1.0'\nedition = '2021'\n")?;
    fs::write(source.join("Cargo.lock"), "version = 4\n\n[[package]]\nname = \"repair_fixture\"\nversion = \"0.1.0\"\n")?;
    fs::write(source.join("src/lib.rs"), BASE)?;
    role_fixture_git(&source, &["init", "--quiet"])?;
    role_fixture_git(&source, &["add", "Cargo.toml", "Cargo.lock", "src/lib.rs"])?;
    role_fixture_git(&source, &["-c", "user.email=repair@example.invalid", "-c", "user.name=Repair fixture", "commit", "--quiet", "-m", "baseline"])?;
    role_fixture_git(root.path(), &["clone", "--quiet", "--bare", source.to_str().ok_or("source path")?, mirror.to_str().ok_or("mirror path")?])?;
    let revision = String::from_utf8(role_fixture_git(&source, &["rev-parse", "HEAD"])?.stdout)?;
    let map = root.path().join("mapping");
    fs::write(&map, json!([{"org_id":"local","factory_project_id":PROJECT,"mirror_path":mirror,
        "remote_url":"http://127.0.0.1:9/fixture.git","publish_branch":"scarlett/fixture","revision":revision.trim()}]).to_string())?;
    for name in ["worktree", "temp", "artifacts"] { fs::create_dir(root.path().join(name))?; }
    let output = Command::new(std::env::current_exe()?)
        .args(["last_failed_repair_retains_the_checked_tree_and_cannot_edit_again", "--nocapture"])
        .env(CHILD, root.path()).env("SCARLETT_LOCAL_REPOSITORY_MAP", map)
        .env("SCARLETT_ARTIFACT_STORE", root.path().join("artifacts"))
        .env_remove("SCARLETT_VERIFIED_RECEIPTS").env_remove("SCARLETT_RELEASE_AUTHORIZATIONS")
        .output()?;
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    Ok(())
}

fn frame(calls: &[(&str, &str, Value)]) -> Value {
    let calls = calls.iter().enumerate().map(|(index, (id, name, args))| {
        json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
    }).collect::<Vec<_>>();
    json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]})
}

fn patch(before: &str, after: &str) -> Value {
    let before = before.lines().nth(1).expect("fixture source line");
    let after = after.lines().nth(1).expect("fixture source line");
    json!({"patch":format!("diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n #[test]\n-{before}\n+{after}\n")})
}

async fn exercise(root: &Path) -> RoleTestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(pool).await?;
    ensure_thread(pool, THREAD, PROJECT, "").await?;
    sqlx::raw_sql(&format!(r#"
        UPDATE scarlett_threads SET metadata = metadata - 'factoryProjectRepositoryId' WHERE id='{THREAD}';
        INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
        VALUES ('{PROJECT}', 'local', 'local', 'Repair fixture', now(), now());
        INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
        VALUES ('a1000000-0000-4000-8000-000000000004', 'local', '{PROJECT}', 'Repair fixture', now(), now());
        INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
        VALUES ('a1000000-0000-4000-8000-000000000005','local','{PROJECT}','a1000000-0000-4000-8000-000000000004','work','["execute"]','[]','{{}}','{{}}',1,'local',now(),now(),now());
        INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
        VALUES ('{BINDING}','local','{PROJECT}','a1000000-0000-4000-8000-000000000005','work','{THREAD}','{PROJECT}','fixture-session','work','active',now());
        INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,claim_generation,available_at,lease_owner,lease_expires_at,created_at,updated_at)
        VALUES ('{PENDING}','local','{PROJECT}','{BINDING}','fixture','fixture','leased',1,1,now(),'{OWNER}','infinity',now(),now());
        INSERT INTO factory_open_runs (kickoff_id,binding_id,role,started_by,org_id,factory_project_id,work_item_id,session_id,thread_id,branch,owner_id,created_at)
        VALUES ('{RUN}','{BINDING}','work','local','local','{PROJECT}','a1000000-0000-4000-8000-000000000005','fixture-session','{THREAD}','work','{OWNER}',now());
    "#)).execute(pool).await?;
    let binding = RunBinding { id:BINDING.into(), session_id:"fixture-session".into(), thread_id:THREAD.into(), resource_id:PROJECT.into() };
    let lease = PublicationLease { task_id:PENDING.into(), generation:1, worker_id:OWNER.into(), worker_principal:"factory:local".into(), pool:pool.clone() };
    let roots = AllowedRoots { worktree:root.join("worktree"), temp:root.join("temp") };
    let checkout = provision(pool, &binding, &roots, Some(lease), None, false, false).await?.ok_or("repository unavailable")?;
    let worktree = checkout.roots.worktree.clone();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sandbox = SandboxToolRunner::new_with_cancel(checkout.roots.clone(), Arc::clone(&cancel))?;
    let attempt = crate::units::run_outcome::AttemptIdentity {
        pending_start_id:PENDING.into(), run_id:RUN.into(), org_id:"local".into(), factory_project_id:PROJECT.into(),
        binding_id:BINDING.into(), work_item_id:"a1000000-0000-4000-8000-000000000005".into(), role:"work".into(), session_id:binding.session_id,
        thread_id:THREAD.into(), resource_id:PROJECT.into(), logical_turn_id:RUN.into(), lease_owner:OWNER.into(), attempt_ordinal:1, claim_generation:1,
    };
    let repository = repository::Repository::new(checkout, pool.clone(), RUN, Arc::clone(&cancel), false, attempt, None, None, tokio::time::Instant::now() + std::time::Duration::from_secs(600));
    let mut schemas = Vec::new();
    repository.schemas(&mut schemas).await?;
    assert!(schemas.iter().any(|schema| schema["function"]["name"] == repository::APPLY));
    let guarded = ReauthorizingProvider::new(RouteAuthorization {
        provider:"openai".into(), model:"fixture".into(), endpoint:"http://127.0.0.1:9/v1".into(), scope:None, owner:None,
    }, Box::new(|_| Box::pin(async {
        super::super::RigChatProvider::new("http://127.0.0.1:9/v1", "fixture")
    })), None, pool.clone());
    let mut tools = AuthorizedTools { provider:&guarded, tools:TurnTools {
        contract_author: None, contract_route: None,
        workspace: None,
        interactive:interactive::InteractiveTools::new(None, None, false),
        policies:tool_permissions::Scoped { pool:pool.clone(), hub:Arc::new(ApprovalHub::default()), thread:THREAD.into(), resource:PROJECT.into(), session:None, origin:tool_permissions::Origin::Dispatched },
        cancel:Arc::clone(&cancel), sandbox:Some(sandbox), outcome:None, repository:Some(repository), review:None, read_tools:None,
    }};
    let check = json!({"package":PACKAGE});
    let provider = FixtureProvider::new(vec![
        frame(&[("initial", repository::APPLY, patch(BASE, INITIAL))]),
        frame(&[("first-check", RUN_CARGO_TEST, check.clone())]),
        frame(&[("repair", repository::APPLY, patch(INITIAL, REPAIR))]),
        frame(&[("final-check", RUN_CARGO_TEST, check), ("forbidden", repository::APPLY, patch(REPAIR, PASS))]),
    ]);
    let config = TurnConfig { model:"fixture".into(), provider:"fixture".into(), instructions:"Repair fixture".into(),
        logical_turn_id:RUN.into(), thread_id:THREAD.into(), resource_id:PROJECT.into(), tools:schemas, max_steps:5, yolo:true };
    let mut sink = PgTurnRowSink::new(pool.clone(), TurnStoreScope::new(THREAD, PROJECT));
    let saved = sink.reserve_request(RUN, RequestBudget { remaining_rounds:5, remaining_tokens:131_072 }, 1)
        .await?.ok_or("could not seed prior request debit")?;
    assert_eq!(saved.remaining_rounds, 4);
    let mut events = FixtureEvents(Arc::new(Mutex::new(Vec::new())));
    let completion = scarlett_runtime::turn::controller_turn::send_async_streaming(&config, "Repair", AsyncTurnDeps {
        provider:&provider, ids:&mut UuidIds, clock:&WallClock, tools:&mut tools, approval:&mut FixtureApproval,
        cancel, history:&ResumedCodingHistory, sink:&mut sink,
    }, &mut events).await?;
    let events = events.0.lock().map_err(|_| "events lock")?;
    let tool = |call| events.iter().find(|event| event["type"] == "tool_end" && event["toolCallId"] == call)
        .map(|event| &event["result"]).ok_or("missing tool result");
    for (call, diagnostic) in [("initial", "initial failure"), ("repair", "last repair failure")] {
        let gate = &tool(call)?["gate"];
        assert_eq!(gate["status"], "failed", "{gate:?}");
        assert!(gate["stdout"].as_str().is_some_and(|log| log.contains(diagnostic)), "{gate:?}");
        assert_eq!(gate["locked_test_gate"]["status"], "rejected");
    }
    assert_eq!(tool("first-check")?["status"], "failed", "{:?}", tool("first-check")?);
    let checked = tool("final-check")?;
    assert_eq!(checked["status"], "failed", "{checked:?}");
    assert!(checked["stdout"].as_str().is_some_and(|log| log.contains("last repair failure")), "{checked:?}");
    let last_tree = tool("repair")?["tree"].as_str().ok_or("repair did not apply")?;
    let applied = String::from_utf8(role_fixture_git(&worktree, &["write-tree"])?.stdout)?;
    assert_eq!(applied.trim(), last_tree, "the last round applied an unverified repair");
    assert_eq!(fs::read_to_string(worktree.join("src/lib.rs"))?, REPAIR);
    assert_eq!(events.iter().filter(|event| event["type"] == "tool_end" && event["result"]["status"] == "applied").count(), 2);
    assert_eq!(provider.requests.lock().map_err(|_| "requests lock")?.len(), 4);
    assert_eq!(tool("forbidden")?["status"], "failed_repair");
    let terminal = events.iter().find(|event| event["type"] == "agent_end").ok_or("missing terminal event")?;
    assert_eq!(terminal["reason"], "failed_repair", "{completion:?}");
    assert_eq!(terminal["evidence"]["tree"], last_tree);
    assert_eq!(terminal["evidence"]["package"], PACKAGE);
    assert_eq!(terminal["evidence"]["exit_code"], checked["exit_code"]);
    assert!(terminal["evidence"]["stdout_tail"].as_str().is_some_and(|log| log.contains("last repair failure")));
    let terminal_evidence = terminal["evidence"].clone();
    drop(events);
    let stored: Value = sqlx::query_scalar(r#"
        SELECT part->'error'->'evidence' FROM scarlett_messages m
        CROSS JOIN LATERAL jsonb_array_elements(m.content::jsonb->'parts') part
        WHERE m.thread_id=$1 AND m."resourceId"=$2 AND part->'error'->>'name'='FailedRepairError'
    "#).bind(THREAD).bind(PROJECT).fetch_one(pool).await?;
    assert_eq!(stored, terminal_evidence);
    Ok(())
}
