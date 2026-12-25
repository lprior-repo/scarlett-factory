use super::{BRANCH, Lab, REMOTE};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::thread::sleep;
use std::time::{Duration, Instant};

const PORT: u16 = 4218;
const INSTALLATION: &str = "ba000000-0000-4000-8000-000000000001";
const REPOSITORY: &str = "ca000000-0000-4000-8000-000000000001";
const REQUEST_ID: &str = "8b000000-0000-4000-8000-000000000012";
const ARGUMENTS: &str = "Fix addition and test the pinned crate.";

pub(super) struct Intake {
    pub(super) session: String,
    pub(super) automation: String,
    pub(super) request: Value,
    pub(super) kickoff: String,
    pub(super) project_id: String,
    pub(super) pending_id: String,
    pub(super) logical_turn_id: String,
}

/// Lowercase canonical UUID grammar, matching what the fixture API and database emit.
fn ensure_uuid(value: &str, what: &str) -> Result<()> {
    let parts: Vec<&str> = value.split('-').collect();
    ensure!(
        parts.len() == 5
            && parts[0].len() == 8
            && parts[1].len() == 4
            && parts[2].len() == 4
            && parts[3].len() == 4
            && parts[4].len() == 12
            && parts.iter().all(|part| !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        "{what} is not a lowercase UUID: {value}"
    );
    Ok(())
}

/// Lowercase 40-hex Git object name grammar.
fn ensure_sha(value: &str, what: &str) -> Result<()> {
    ensure!(
        value.len() == 40
            && value
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "{what} is not a lowercase hex SHA: {value}"
    );
    Ok(())
}

/// Non-negative decimal integer grammar for values interpolated into SQL literals.
fn ensure_digits(value: &str, what: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()),
        "{what} is not a decimal integer: {value}"
    );
    Ok(())
}

/// Installations, repository link, intake request, approval and session binding,
/// ending with the pending start held by the witness trigger.
pub(super) fn start(lab: &Lab, project: &str, item: &str, pin: &str) -> Result<Intake> {
    ensure_uuid(project, "project")?;
    ensure_uuid(item, "work item")?;
    ensure_sha(pin, "pinned revision")?;

    lab.sql(&format!(
        "INSERT INTO source_control_installations (id,integration_id,org_id,connected_by_user_id,external_id,provider_metadata,created_at) \
         VALUES ('{INSTALLATION}','github','local','local','fixture','{{}}',now()); \
         INSERT INTO source_control_repositories (id,installation_id,external_id,slug,default_branch,provider_metadata,created_at,updated_at) \
         VALUES ('{REPOSITORY}','{INSTALLATION}','fixture','local/fixture','main','{{}}',now(),now());"
    ))
    .context("source control fixture insert")?;

    let path = format!("/web/factory/projects/{project}");
    let connections = format!("{path}/source-control-connections");
    let created = lab
        .http(
            PORT,
            &connections,
            Some(&json!({"integrationId":"github","installationId":INSTALLATION})),
        )
        .context("source control connection")?;
    let connection = created["connection"]["id"]
        .as_str()
        .context("connection id missing")?;
    ensure_uuid(connection, "connection")?;
    lab.http(
        PORT,
        &format!("{connections}/{connection}/repositories"),
        Some(&json!({"repositoryId":REPOSITORY,"branch":"main","selectIntake":false})),
    )
    .context("repository link")?;
    let listed = lab
        .http(PORT, &connections, None)
        .context("connection listing")?;
    let link = listed["connections"][0]["repositories"][0]["id"]
        .as_str()
        .context("linked repository id missing")?;
    ensure_uuid(link, "linked repository")?;
    lab.write_json(
        "repositories.json",
        &json!([{
            "org_id":"local",
            "factory_project_id":project,
            "project_repository_id":link,
            "remote_url":REMOTE,
            "publish_branch":BRANCH,
            "revision":pin,
            "token_env":"SCARLETT_GIT_FIXTURE"
        }]),
    )
    .context("repositories fixture write")?;

    let card = lab.read_json("card").context("intake card missing")?;
    let revision = card["workItem"]
        .get("revision")
        .context("card revision missing")?;
    let request = json!({
        "requestId": REQUEST_ID,
        "expectedRevision": revision,
        "role": "work",
        "skillName": "factory-build",
        "arguments": ARGUMENTS,
    });
    let automation = format!("{path}/work-items/{item}/automation-runs");
    let accepted = lab
        .http(PORT, &automation, Some(&request))
        .context("automation intake")?;
    lab.write_json("accepted.json", &accepted)
        .context("accepted response write")?;

    lab.wait_sql(
        &format!("SELECT status FROM factory_deferred_decisions WHERE work_item_id='{item}'"),
        "proposed",
    )
    .context("decision never reached proposed")?;
    let decision = lab
        .sql(&format!(
            "SELECT id FROM factory_deferred_decisions WHERE work_item_id='{item}'"
        ))
        .context("decision id read")?;
    ensure_uuid(&decision, "decision")?;
    let generation = lab
        .sql(&format!(
            "SELECT delivery_generation FROM factory_deferred_decisions WHERE id='{decision}'"
        ))
        .context("delivery generation read")?;
    ensure_digits(&generation, "delivery generation")?;
    let kickoff = format!("decision:{decision}:{generation}");

    // Hold this run's pending start until both workers are subscribed so the owner
    // cannot emit its first turn event before the owning stream is ready.
    lab.sql(&format!(
        "CREATE FUNCTION fixture_hold_witness_start() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
         IF OLD.kickoff_key = '{kickoff}' AND NEW.status = 'leased' THEN \
           RETURN NULL; \
         END IF; \
         RETURN NEW; \
         END $$; \
         CREATE TRIGGER fixture_hold_witness_start BEFORE UPDATE OF status ON factory_pending_starts \
         FOR EACH ROW EXECUTE FUNCTION fixture_hold_witness_start();"
    ))
    .context("hold trigger install")?;
    lab.http(
        PORT,
        &format!("{path}/decisions/{decision}/approve"),
        Some(&json!({})),
    )
    .context("decision approval")?;
    lab.wait_sql(
        &format!(
            "SELECT count(*) FROM factory_pending_starts s JOIN factory_run_bindings b ON b.id::text=s.binding_id \
             WHERE s.org_id='local' AND s.factory_project_id='{project}' AND s.kickoff_key='{kickoff}' \
             AND s.status='pending' AND b.work_item_id='{item}' AND b.status='active'"
        ),
        "1",
    )
    .context("approved run has no active session binding")?;
    let pending_id = lab
        .sql(&format!(
            "SELECT s.id::text FROM factory_pending_starts s JOIN factory_run_bindings b \
         ON b.id::text=s.binding_id WHERE s.org_id='local' \
         AND s.factory_project_id='{project}' AND s.kickoff_key='{kickoff}' \
         AND s.status='pending' AND b.org_id=s.org_id \
         AND b.factory_project_id=s.factory_project_id \
         AND b.work_item_id='{item}' AND b.status='active'"
        ))
        .context("pending start identity read")?;
    ensure_uuid(&pending_id, "pending start")?;
    let logical_turn_id = format!("factory-kickoff:{pending_id}");
    let session = lab.sql(&format!(
        "SELECT b.session_id FROM factory_pending_starts s JOIN factory_run_bindings b ON b.id::text=s.binding_id \
         WHERE s.id='{pending_id}'::uuid AND s.org_id='local' AND s.factory_project_id='{project}' \
         AND s.kickoff_key='{kickoff}' AND b.org_id=s.org_id \
         AND b.factory_project_id=s.factory_project_id \
         AND b.work_item_id='{item}' AND b.status='active'"
    ))
    .context("session binding read")?;
    ensure!(
        !session.is_empty(),
        "approved run has no active session binding"
    );
    ensure!(
        session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b)),
        "invalid session path"
    );
    Ok(Intake {
        session,
        automation,
        request,
        kickoff,
        project_id: project.to_owned(),
        pending_id,
        logical_turn_id,
    })
}

/// Drop the hold trigger, wait for the dispatcher claim and return the lease row.
pub(super) fn release(lab: &Lab, intake: &Intake) -> Result<Value> {
    lab.sql("DROP TRIGGER fixture_hold_witness_start ON factory_pending_starts; DROP FUNCTION fixture_hold_witness_start();")
        .context("hold trigger drop")?;
    let sql = format!(
        "SELECT COALESCE((SELECT json_build_object('task_id', id, 'generation', claim_generation, \
          'worker_id', lease_owner) FROM factory_pending_starts \
          WHERE id='{}'::uuid AND org_id='local' AND factory_project_id='{}' \
          AND kickoff_key='{}' AND status='leased' AND claim_generation > 0 \
          AND lease_owner IS NOT NULL LIMIT 1), 'null'::json)",
        intake.pending_id, intake.project_id, intake.kickoff
    );
    let start = Instant::now();
    let timeout = Duration::from_secs(30);
    let interval = Duration::from_millis(100);
    while start.elapsed() < timeout {
        let row = lab.sql(&sql).context("lease status read")?;
        let value: Value = serde_json::from_str(&row).context("lease status was not JSON")?;
        if !value.is_null() {
            let task_id = value["task_id"].as_str().context("lease task id missing")?;
            ensure_uuid(task_id, "lease task")?;
            ensure!(
                task_id == intake.pending_id,
                "leased task differs from pending start"
            );
            ensure_digits(&value["generation"].to_string(), "lease generation")?;
            let worker = value["worker_id"]
                .as_str()
                .context("lease worker missing")?;
            ensure!(
                !worker.is_empty() && worker.contains(':'),
                "lease worker id is malformed: {worker}"
            );
            return Ok(value);
        }
        sleep(interval.min(timeout.saturating_sub(start.elapsed())));
    }
    let status = lab
        .sql(&format!(
            "SELECT COALESCE((SELECT status FROM factory_pending_starts \
             WHERE id='{}'::uuid AND org_id='local' AND factory_project_id='{}' \
             AND kickoff_key='{}' LIMIT 1), 'missing')",
            intake.pending_id, intake.project_id, intake.kickoff
        ))
        .context("lease timeout status read")?;
    anyhow::bail!(
        "dispatcher lease timed out after {} seconds; latest start status: {}",
        timeout.as_secs(),
        status
    )
}

/// Post-restart intake semantics: the original request replays, a conflicting
/// request under the same id is rejected with HTTP 409, and no duplicate rows appear.
pub(super) fn replay(lab: &Lab, intake: &Intake) -> Result<()> {
    let accepted: Value = lab
        .read_json("accepted.json")
        .context("accepted response missing")?;
    ensure!(
        accepted["status"].as_str() == Some("committed"),
        "intake was never committed"
    );
    let repeated = lab
        .http(PORT, &intake.automation, Some(&intake.request))
        .context("repeated intake request")?;
    lab.write_json("repeated.json", &repeated)
        .context("repeated response write")?;
    ensure!(
        repeated["status"].as_str() == Some("replayed"),
        "repeated request was not replayed"
    );
    let mut conflicting = intake.request.clone();
    conflicting["arguments"] = json!("Different work under the original request ID.");
    let (status, body) = super::http_status(lab, PORT, &intake.automation, &conflicting)
        .context("conflicting intake request")?;
    ensure!(
        status == 409,
        "conflicting request returned HTTP {status}, expected 409"
    );
    lab.write_json("conflict.json", &body)
        .context("conflict response write")?;
    ensure!(
        body["status"].as_str() == Some("rejected"),
        "conflict was not rejected"
    );
    ensure!(
        body["code"].as_str() == Some("request_id_conflict"),
        "conflict code mismatch"
    );
    ensure!(
        body["requestId"] == intake.request["requestId"],
        "conflict requestId mismatch"
    );
    ensure!(
        lab.sql("SELECT count(*) FROM factory_deferred_decisions")?
            .trim()
            == "1",
        "deferred decisions leaked"
    );
    ensure!(
        lab.sql("SELECT count(*) FROM factory_pending_starts")?
            .trim()
            == "1",
        "pending starts leaked"
    );
    Ok(())
}
