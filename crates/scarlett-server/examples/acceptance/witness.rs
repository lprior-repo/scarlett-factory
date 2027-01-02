use super::{BRANCH, ChildGuard, Lab, REMOTE, calls, git, intake, output, proposal, setup};
use anyhow::{Context, Result, ensure};
use ring::signature::{ED25519, UnparsedPublicKey};
use scarlett_runtime::artifacts::access::{
    ArtifactAccessScope, encode_signed_binding, signed_scope_payload,
};
use serde_json::{Map, Value, json};
use std::{fs, time::Instant};

const LIVE_PROVIDER: &str = "http://127.0.0.1:11001";

/// Disjoint, contiguous phase clock: each `mark` records the time since the previous mark,
/// so the phases always account for `total_ms` (up to millisecond truncation).
pub(super) struct Phases {
    origin: Instant,
    last: Instant,
    rows: Map<String, Value>,
}

impl Phases {
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self {
            origin: now,
            last: now,
            rows: Map::new(),
        }
    }
    pub(super) fn mark(&mut self, name: &str) {
        let now = Instant::now();
        self.rows
            .insert(name.to_owned(), json!((now - self.last).as_millis()));
        self.last = now;
    }
    pub(super) fn finish(mut self) -> Map<String, Value> {
        let total = (self.last - self.origin).as_millis();
        self.rows.insert("total_ms".to_owned(), json!(total));
        self.rows
    }
}

fn absent(lab: &Lab) -> Result<()> {
    ensure!(
        git(&lab.dir, &["for-each-ref", "refs/heads/scarlett/verified"])?.is_empty(),
        "destination already exists"
    );
    Ok(())
}

pub(super) fn verify(
    lab: &Lab,
    pin: &str,
    tree: &str,
    lease: &Value,
    artifact: &str,
) -> Result<()> {
    absent(lab)?;
    ensure!(
        tree.len() == 40 && tree.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid tree"
    );
    setup::protected_inputs_unchanged(&lab.file("worktree"), pin, tree)
        .context("protected fixture inputs changed before independent evaluation")?;
    let check = lab.file("precheck");
    output(
        lab.cmd("git")
            .args(["clone", "-q", "--no-local"])
            .arg(lab.file("trusted-fixture.git"))
            .arg(&check),
    )?;
    let patch = lab.read_json("a2")?;
    let approved = patch["patch"].as_str().context("missing approved patch")?;
    ensure!(
        blake3::hash(approved.as_bytes()).to_hex().as_str() == artifact,
        "patch identity changed"
    );
    fs::write(lab.file("approved.patch"), approved)?;
    fs::create_dir(lab.file("evidence"))?;
    let repository_binding = lab.read_json("repositories.json")?;
    let tenant = repository_binding[0]["org_id"]
        .as_str()
        .context("trusted repository tenant missing")?;
    let project = repository_binding[0]["factory_project_id"]
        .as_str()
        .context("trusted repository project missing")?;
    let repository = repository_binding[0]["project_repository_id"]
        .as_str()
        .context("trusted repository link missing")?;
    let resource = format!("project:{project}:repository:{repository}");
    let scope = ArtifactAccessScope::new(tenant, &resource)?;
    let signing_key_bytes = fs::read(lab.file("verifier-keys/caller.pk8"))?;
    let signing_key = ring::signature::Ed25519KeyPair::from_pkcs8(&signing_key_bytes)
        .map_err(|_| anyhow::anyhow!("trusted supervisor binding signer is invalid"))?;
    let binding_signature = signing_key.sign(&signed_scope_payload(&scope));
    let binding = encode_signed_binding(&scope, binding_signature.as_ref())?;
    let _store =
        scarlett_runtime::artifacts::ArtifactStore::initialize_with_trusted_caller_authority(
            &lab.file("artifacts"),
            &fs::read(lab.file("caller.pub"))?,
        )?;
    fs::write(lab.file("caller-binding"), &binding)?;
    let mut verify = lab.bin_cmd("dev");
    verify
        .env("SCARLETT_COMPILER_IMAGE_DIR", lab.file("verifier-images"))
        .env("SCARLETT_ARTIFACT_STORE", lab.file("artifacts"))
        .env(
            "SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY",
            lab.file("caller.pub"),
        )
        .env("SCARLETT_VERIFIER_PUBLIC_KEY", lab.file("verifier.pub"))
        .arg("verify")
        .arg("--checkout")
        .arg(&check)
        .args([
            "--base",
            pin,
            "--tree",
            tree,
            "--package",
            setup::PACKAGE,
            "--require-test",
            setup::REQUIRED_TESTS[0],
            "--cache",
        ])
        .arg(lab.file("evidence"));
    let mut supervisor_input = binding;
    supervisor_input.extend_from_slice(&fs::read(lab.file("approved.patch"))?);
    verify
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(fs::File::create(lab.file("verifier.log"))?);
    if lab.mode == "reject-unsigned" {
        verify.env_remove("SCARLETT_VERIFIER_SIGNING_KEY");
    } else {
        verify
            .arg("--signing-key")
            .arg(lab.file(if lab.mode == "reject-authority" {
                "verifier-keys/rogue-verifier.pk8"
            } else {
                "verifier-keys/verifier.pk8"
            }))
            .arg("--receipt-dir")
            .arg(lab.file("receipts"))
            .arg("--task-id")
            .arg(lease["task_id"].as_str().context("missing lease task")?)
            .arg("--generation")
            .arg(
                lease["generation"]
                    .as_u64()
                    .context("missing lease generation")?
                    .to_string(),
            )
            .arg("--worker-id")
            .arg(
                lease["worker_id"]
                    .as_str()
                    .context("missing lease worker")?,
            )
            .arg("--author-id")
            .arg(
                lease["worker_id"]
                    .as_str()
                    .context("missing lease worker")?,
            )
            .arg("--repository")
            .arg(REMOTE)
            .arg("--branch")
            .arg(BRANCH);
    }
    let mut verifier = verify.spawn()?;
    use std::io::Write;
    let mut stdin = verifier
        .stdin
        .take()
        .context("verifier input pipe unavailable")?;
    let result = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(&supervisor_input));
        let output = verifier.wait_with_output()?;
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("supervisor input writer panicked"))??;
        Ok::<_, anyhow::Error>(output)
    })?;
    ensure!(
        result.status.success(),
        "independent verification failed: {}",
        result.status
    );
    let raw = String::from_utf8(result.stdout)?;
    ensure!(
        fs::read(lab.file("protected.rs"))?
            == fs::read(check.join("approved-tool-fixture/tests/pair.rs"))?,
        "protected test changed"
    );
    let evidence: Value = serde_json::from_str(&raw)?;
    ensure!(
        evidence["artifact_id"] == artifact
            && evidence["tree"] == tree
            && evidence["base"] == pin
            && evidence["passed"] == 1
            && evidence["failed"] == 0
            && evidence["ignored"] == 0
            && evidence["formatted"] == true,
        "independent evidence mismatch"
    );
    ensure!(
        evidence["required_tests"] == json!(["adds_pair"]),
        "mandatory test missing"
    );
    if lab.mode == "reject-unsigned" {
        ensure!(
            evidence.get("reviewer_id").is_none(),
            "unsigned verification unexpectedly emitted a reviewer"
        );
        fs::write(lab.file(&format!("receipts/{tree}.json")), raw.as_bytes())?;
    } else {
        let receipt_bytes = fs::read(lab.file(&format!("receipts/{tree}.json")))?;
        let receipt: Value = serde_json::from_slice(&receipt_bytes)?;
        let signature = fs::read(lab.file(&format!("receipts/{tree}.sig")))?;
        let public_key = fs::read(lab.file(if lab.mode == "reject-authority" {
            "rogue-verifier.pub"
        } else {
            "verifier.pub"
        }))?;
        UnparsedPublicKey::new(&ED25519, public_key)
            .verify(&receipt_bytes, &signature)
            .map_err(|_| anyhow::anyhow!("verifier receipt signature invalid"))?;
        ensure!(
            receipt == evidence && signature.len() == 64,
            "signed receipt does not match verification evidence"
        );
        ensure!(
            receipt["task_id"] == lease["task_id"]
                && receipt["generation"] == lease["generation"]
                && receipt["worker_id"] == lease["worker_id"]
                && receipt["author_id"] == lease["worker_id"]
                && receipt["branch"] == BRANCH
                && receipt["repository"] == REMOTE
                && receipt["reviewer_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("ed25519:"))
                && receipt["reviewer_id"] != receipt["author_id"],
            "verification receipt identity binding mismatch"
        );
    }
    lab.write_json("evidence.json", &evidence)?;
    absent(lab)
}

fn remote(lab: &Lab) -> Result<ChildGuard> {
    let log = fs::File::create(lab.file("git.log"))?;
    ChildGuard::spawn(
        lab.cmd("systemd-socket-activate")
            .env("PATH", "/usr/bin:/bin")
            .args(["-l", "127.0.0.1:45731", "--accept", "--inetd"])
            .arg(std::env::current_exe()?)
            .arg("git-remote-serve")
            .arg(&lab.dir)
            .stdout(log.try_clone()?)
            .stderr(log),
    )
}

fn verify_interrupted_receipt(lab: &Lab, tree: &str) -> Result<()> {
    let signed = fs::read(lab.file(&format!("receipts/{tree}.json")))?;
    let signature = fs::read(lab.file(&format!("receipts/{tree}.sig")))?;
    let receipt: Value = serde_json::from_slice(&signed)?;
    let evidence = lab.read_json("evidence.json")?;
    ensure!(
        receipt == evidence,
        "interrupted receipt differs from verified evidence"
    );
    ensure!(
        signature.len() == 64,
        "interrupted receipt signature has invalid length"
    );
    UnparsedPublicKey::new(&ED25519, fs::read(lab.file("verifier.pub"))?)
        .verify(&signed, &signature)
        .map_err(|_| anyhow::anyhow!("interrupted receipt signature mismatch"))?;
    Ok(())
}

pub(super) fn apply_signed_rejection(lab: &Lab, tree: &str, lease: &Value) -> Result<()> {
    if !matches!(
        lab.mode.as_str(),
        "reject-receipt" | "reject-stale" | "reject-expired" | "reject-policy"
    ) {
        return Ok(());
    }
    let receipt_path = lab.file(&format!("receipts/{tree}.json"));
    let signature_path = lab.file(&format!("receipts/{tree}.sig"));
    let mut receipt: Value = serde_json::from_slice(&fs::read(&receipt_path)?)?;
    let lease_generation = lease["generation"]
        .as_u64()
        .context("missing lease generation")?;
    match lab.mode.as_str() {
        "reject-receipt" => {
            let wrong_tree = if tree.starts_with('c') { "b" } else { "c" };
            receipt["tree"] = json!(wrong_tree.repeat(40));
        }
        "reject-stale" => {
            receipt["generation"] = json!(lease_generation.saturating_sub(1));
        }
        "reject-expired" => receipt["expires"] = json!(1),
        "reject-policy" => receipt["policy"] = json!("unapproved-policy"),
        _ => anyhow::bail!("unexpected reject mode"),
    }
    let bytes = serde_json::to_vec(&receipt)?;
    let private_key = fs::read(lab.file("verifier-keys/verifier.pk8"))?;
    let signer = ring::signature::Ed25519KeyPair::from_pkcs8(&private_key)
        .map_err(|_| anyhow::anyhow!("fixture verifier key is invalid"))?;
    let signature = signer.sign(&bytes);
    fs::write(receipt_path, &bytes)?;
    fs::write(signature_path, signature.as_ref())?;
    UnparsedPublicKey::new(&ED25519, fs::read(lab.file("verifier.pub"))?)
        .verify(&bytes, signature.as_ref())
        .map_err(|_| anyhow::anyhow!("constructed rejection receipt signature invalid"))?;
    Ok(())
}

pub(super) fn exercise(lab: &Lab) -> Result<()> {
    let mut phases = Phases::new();
    let _db = lab.database().context("private database startup")?;
    let pin = setup::setup(lab).context("fixture baseline")?;
    let mut git_server = remote(lab)?;
    let models = lab
        .http(11001, "/v1/models", None)
        .context("local model discovery")?;
    let model = models["data"][0]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("no live model")?;
    let builder=lab.app(4218,"http://127.0.0.1:11001",model,"You are editing Rust. Respond with only a corrected expression using variables a and b; optional Markdown inline backticks or a Rust code fence are allowed. No commentary or other code. No tool calls. /no_think")?;
    phases.mark("setup_ms");
    let (project, item, tree) = proposal::propose(lab, model, &pin).context("live proposal")?;
    lab.enroll_verifier(&project)?;
    phases.mark("model_ms");
    drop(builder);
    let (url, executor, instructions, mut scripted) = proposal::provider(lab, model)?;
    ensure!(
        url.strip_prefix("http://127.0.0.1:")
            .and_then(|p| p.parse::<u16>().ok())
            .is_some_and(|p| p != 0),
        "non-local provider"
    );
    let tool_provider = match (lab.execution.as_str(), scripted.is_some()) {
        ("live", false) => {
            ensure!(
                url == LIVE_PROVIDER && executor == model,
                "live tool requests must use the discovered local model"
            );
            "local-live"
        }
        ("scripted", true) => {
            ensure!(
                url != LIVE_PROVIDER,
                "hybrid tool requests must use the scripted provider"
            );
            "scripted-loopback"
        }
        _ => anyhow::bail!("tool provider does not match the requested execution mode"),
    };
    let mut peer = lab.app(4219, &url, &executor, &instructions)?;
    let mut app = lab.app(4218, &url, &executor, &instructions)?;
    phases.mark("provider_ms");
    let intake = intake::start(lab, &project, &item, &pin).context("request and binding")?;
    setup::write_funding_policy(
        lab,
        &intake.logical_turn_id,
        &project,
        &item,
        &executor,
        &url,
    )?;
    drop(app);
    drop(peer);
    peer = lab.app(4219, &url, &executor, &instructions)?;
    app = lab.app(4218, &url, &executor, &instructions)?;
    let mut streams = [
        lab.stream(4218, &intake.session)?,
        lab.stream(4219, &intake.session)?,
    ];
    let lease = intake::release(lab, &intake).context("dispatch release")?;
    let worker = lease["worker_id"].as_str().context("no worker")?;
    let owner = worker.split(':').take(2).collect::<Vec<_>>().join(":");
    let mut port = None;
    for p in [4218, 4219] {
        if fs::read_to_string(lab.file(&format!("app-{p}.log")))?
            .contains(&format!("Factory dispatcher online: {owner}"))
        {
            ensure!(port.replace(p).is_none(), "ambiguous owner");
        }
    }
    let port = port.context("no owning process")?;
    git_server.alive()?;
    if let Some(provider) = scripted.as_mut() {
        provider.alive()?;
    }
    phases.mark("intake_ms");
    calls::approve(
        lab,
        port,
        &intake.session,
        &mut streams[usize::from(port - 4218)],
        &pin,
        &tree,
        &lease,
    )
    .context("guided execution")?;
    phases.mark("execution_ms");
    drop(streams);
    let mut result = json!({"mode":lab.mode,"execution":lab.execution,"tool_provider":tool_provider,"model":model,"base":pin,"tree":tree});
    if lab.mode == super::INTERRUPT {
        // Kill both workers while the owner is parked, without approving publication.
        drop(app);
        drop(peer);
        let _replacement = lab.app(4218, &url, &executor, &instructions)?;
        let generation = lease["generation"]
            .as_u64()
            .context("missing lease generation")?;
        let recovered = format!(
            "SELECT count(*) FROM factory_pending_starts WHERE status='failed' \
             AND claim_generation > {generation} AND lease_owner IS NULL"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(75);
        while lab.sql(&recovered)? != "1" {
            ensure!(
                Instant::now() < deadline,
                "replacement did not fence the interrupted run"
            );
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        intake::replay(lab, &intake).context("replay after interruption")?;
        ensure!(
            lab.sql("SELECT count(*) FROM factory_open_runs")? == "1"
                && lab.sql(
                    "SELECT count(*) FROM factory_open_runs \
                     WHERE closed_at IS NOT NULL AND end_reason IS NULL"
                )? == "1",
            "interrupted run was duplicated or given a fabricated outcome"
        );
        verify_interrupted_receipt(lab, &tree)?;
        absent(lab)?;
        ensure!(
            !fs::read_to_string(lab.file("requests"))?.contains("git-receive-pack"),
            "interrupted worker attempted publication"
        );
        result["terminal"] = json!("failed");
        result["receipt_verified"] = json!(true);
        result["replayed"] = json!(true);
        result["conflict_rejected"] = json!(true);
        result["branch_created"] = json!(false);
        result["receive_pack"] = json!(false);
        phases.mark("closeout_ms");
    } else if lab.mode == "publish" {
        lab.wait_sql(
            "SELECT end_reason FROM factory_open_runs WHERE closed_at IS NOT NULL",
            "complete",
        )?;
        let path = format!(
            "/api/agent-controller/code/sessions/{}/threads/{}/messages",
            intake.session, intake.session
        );
        let before = lab.http(port, &path, None)?;
        lab.write_json("before.json", &before)?;
        drop(app);
        drop(peer);
        let _restart = lab.app(4218, &url, &executor, &instructions)?;
        let after = lab.http(4218, &path, None)?;
        lab.write_json("after.json", &after)?;
        ensure!(
            before == after
                && before["messages"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty()),
            "restart transcript mismatch"
        );
        phases.mark("restart_ms");
        intake::replay(lab, &intake).context("replay and conflicting request")?;
        phases.mark("replay_ms");
        let commit = setup::green(lab, &pin, &tree).context("independent fresh checkout")?;
        phases.mark("checkout_ms");
        result["commit"] = json!(commit);
        result["test"] = json!("adds_pair");
        result["parent"] = json!("failed");
        result["published"] = json!("passed");
        result["replayed"] = json!(true);
        result["conflict_rejected"] = json!(true);
    } else {
        absent(lab)?;
        ensure!(
            !fs::read_to_string(lab.file("requests"))?.contains("git-receive-pack"),
            "rejected write reached Git"
        );
        result["terminal"] = json!("error");
        result["branch_created"] = json!(false);
        result["receive_pack"] = json!(false);
        phases.mark("closeout_ms");
    }
    result
        .as_object_mut()
        .context("result is not an object")?
        .extend(phases.finish());
    lab.write_json("result.json", &result)
}
