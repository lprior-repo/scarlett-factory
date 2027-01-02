use super::{Lab, PLAIN_RUNNER, PROTECTED_TEST, REPOSITORY, Serve, TestResult, VerificationAnswer, VerificationRequest, assert_policy_refusal, fixed, judge};
use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions}};
use std::{fs, str::FromStr};

const CONTRACT: &str = "#[test]
fn spec_001_example_negative() {
    assert_eq!(::fixture::add(-613, 5), -608);
}

#[test]
fn spec_001_property_negative() {
    for value in -32..0 {
        assert_eq!(::fixture::add(value, 5), value + 5);
    }
}
";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_PG_TEST_URL on a disposable loopback port"]
async fn verifier_exempts_only_the_exact_approved_test_target() -> TestResult {
    let lab = Lab::new()?;
    let mut request = lab.candidate(&fixed().replace("add(2, 0), 2", "add(3, 0), 3"))?;
    let digest = blake3::hash(CONTRACT.as_bytes()).to_hex().to_string();
    request.contract_test = Some(digest.clone());
    let (pool, schema, url) = contract_database(&request).await?;
    let result = verify_test_changes(&lab, &pool, &url, request, &digest).await;
    let cleanup = sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE")).execute(&pool).await;
    result?;
    cleanup?;
    Ok(())
}

async fn verify_test_changes(lab: &Lab, pool: &PgPool, url: &str,
    mut request: VerificationRequest, digest: &str) -> TestResult {
    let _serve = Serve(lab.serve_command().env("SCARLETT_VERIFIER_DATABASE_URL", url).spawn()?);
    for target in [None, Some("pair"), Some("fixture")] {
        let changes = target.map_or_else(|| serde_json::json!([]), |target| serde_json::json!([{
            "crate_name": "fixture", "target": target, "module_path": "tests", "name": "guard", "action": "change"
        }]));
        sqlx::query("UPDATE factory_clause_contracts SET approved_test_changes=$1")
            .bind(changes).execute(pool).await?;
        request.request_id = super::Uuid::new_v4().simple().to_string();
        lab.submit(&request)?;
        let answer = lab.answer(&request)?;
        if target == Some("fixture") {
            assert_eq!(answer, VerificationAnswer::Issued);
        } else {
            assert_policy_refusal(&answer, "src/lib.rs\"::tests::guard");
            assert_eq!(lab.receipts()?, 0);
        }
    }
    let source = fixed().replace("a + b", "if a < 0 { 0 } else { a + b }");
    let mut failing = lab.candidate(&source)?;
    failing.task_id = request.task_id;
    failing.contract_test = Some(digest.to_owned());
    lab.submit(&failing)?;
    assert_eq!(lab.answer(&failing)?, VerificationAnswer::Rejected {
        code: super::RejectionCode::HoldoutFailed, detail: format!("contract:{digest}"),
    });
    Ok(())
}

async fn contract_database(request: &VerificationRequest) -> TestResult<(PgPool, String, String)> {
    let raw = std::env::var("SCARLETT_PG_TEST_URL")?;
    let options = PgConnectOptions::from_str(&raw)?;
    assert!(matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1"));
    assert!(!matches!(options.get_port(), 5432 | 54341));
    let schema = format!("verify_approval_{}", super::Uuid::new_v4().simple());
    let mut url = url::Url::parse(&raw)?;
    url.query_pairs_mut().append_pair("options", &format!("-c search_path={schema}"));
    let pool = PgPoolOptions::new().max_connections(2)
        .connect_with(PgConnectOptions::from_str(url.as_str())?).await?;
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema};
        CREATE TABLE factory_run_bindings (id text, org_id text, factory_project_id text,
          thread_id text, resource_id text, work_item_id text, role text, status text, locked_contract jsonb);
        CREATE TABLE scarlett_threads (id text, \"resourceId\" text, metadata jsonb);
        CREATE TABLE factory_board_items (id text, org_id text, factory_project_id text, work_item_id text);
        CREATE TABLE factory_pending_starts (id text, binding_id text, org_id text, factory_project_id text,
          claim_generation bigint, lease_owner text, verification_repository text, verification_base text,
          status text, lease_expires_at timestamptz);
        CREATE TABLE factory_contract_submissions (org_id text, factory_project_id text,
          work_item_id text, version integer, decision text, draft jsonb);
        CREATE TABLE factory_clause_contracts (org_id text, factory_project_id text,
          work_item_id text, version integer, state text, approved_test_changes jsonb);
        INSERT INTO scarlett_threads VALUES ('thread','project','{{}}');
        INSERT INTO factory_board_items VALUES ('card','local','project','bead');
        INSERT INTO factory_clause_contracts VALUES ('local','project','bead',1,'accepted','[]');"))
        .execute(&mut *tx).await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0646-quality-evidence.sql"))
        .execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_contract_submissions VALUES ('local','project','bead',1,'approved',$1)")
        .bind(serde_json::json!({"acceptance_test": CONTRACT})).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_run_bindings SELECT 'binding','local','project','thread','project','card','work','active',
        jsonb_build_object('version',version,'draft',draft) FROM factory_contract_submissions")
        .execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_pending_starts VALUES ($1,'binding','local','project',1,$2,$3,$4,
        'leased',now()+interval '10 minutes')").bind(&request.task_id).bind(&request.worker_id)
        .bind(REPOSITORY).bind(&request.base).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((pool, schema, url.into()))
}

#[test]
fn a_candidate_cannot_replace_or_remove_a_locked_acceptance_test() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        fs::write(seed.join("tests/acceptance.rs"), PROTECTED_TEST)?;
        Ok(())
    })?;
    lab.write_policy(Some(&["**"]))?;
    for remove in [false, true] {
        let answer = judge(&lab, |checkout| {
            fs::write(checkout.join("src/lib.rs"), fixed())?;
            let acceptance = checkout.join("tests/acceptance.rs");
            if remove {
                fs::remove_file(acceptance)?;
            } else {
                fs::write(acceptance, "#[test]\nfn adds_pair() {}\n")?;
            }
            Ok(())
        })?;
        assert_policy_refusal(&answer, "trusted tests");
    }
    Ok(())
}

#[test]
fn a_candidate_cannot_change_locked_contract_types_or_invariants() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        fs::create_dir_all(seed.join(".scarlett/contracts"))?;
        fs::write(seed.join(".scarlett/contracts/types.rs"), "pub struct Account;\n")?;
        fs::write(seed.join(".scarlett/contracts/invariants.md"), "Balance is nonnegative.\n")?;
        Ok(())
    })?;
    lab.write_policy(Some(&["**"]))?;
    for path in [".scarlett/contracts/types.rs", ".scarlett/contracts/invariants.md"] {
        let answer = judge(&lab, |checkout| {
            fs::write(checkout.join("src/lib.rs"), fixed())?;
            fs::write(checkout.join(path), "changed\n")?;
            Ok(())
        })?;
        assert_policy_refusal(&answer, "trusted acceptance contracts");
    }
    Ok(())
}
