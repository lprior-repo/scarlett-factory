use serde_json::json;
use sha2::{Digest, Sha256};

use crate::e2e_support::{Call, Caller, Stack};

const MANIFEST: &str = "version: scarlett/v1\nname: files\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n";
const MISSING: &str = "00000000000000000000000000";

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn member(stack: &Stack, name: &str) -> anyhow::Result<(uuid::Uuid, Caller)> {
    let project = stack.project(name).await?;
    Ok((project, Caller::token(&stack.token(&[project]).await?, project)))
}

async fn bytes_post(stack: &Stack, caller: &Caller, path: &str, body: &[u8]) -> anyhow::Result<Call> {
    stack
        .send(caller, "POST", path, Some(body.to_vec()), "application/octet-stream", &[])
        .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn blobs_and_captures_follow_the_run_through_archive_and_delete() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let (project, owner) = member(&stack, "artifacts-owner").await?;
    let (_, other) = member(&stack, "artifacts-other").await?;
    let created = stack
        .post(
            &owner,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"w.yaml"},
                "workflows":{"w.yaml":{"source":MANIFEST,"files":{}}}}),
        )
        .await?;
    expect(&created, 201, "create run")?;
    let run = created.json["id"].as_str().unwrap_or_default().to_owned();
    let payload = b"hello blob";
    let digest = hex(payload);
    let mut failures = Vec::new();

    let stored = bytes_post(&stack, &owner, &format!("/api/v1/runs/{run}/blobs"), payload).await?;
    if stored.status != 200 || stored.json["hash"] != digest {
        failures.push(format!("write blob: {} {}", stored.status, stored.text));
    }
    let read = stack
        .get(&owner, &format!("/api/v1/runs/{run}/blobs/{digest}"))
        .await?;
    if read.status != 200 || read.bytes != payload {
        failures.push(format!("read blob: {} {}", read.status, read.text));
    }
    let upper = stack
        .get(&owner, &format!("/api/v1/runs/{run}/blobs/{}", digest.to_uppercase()))
        .await?;
    if upper.status != 200 || upper.bytes != payload {
        failures.push(format!("read blob by upper-case hash: {}", upper.status));
    }
    let bad = stack
        .get(&owner, &format!("/api/v1/runs/{run}/blobs/xyz"))
        .await?;
    if bad.status != 400 || !bad.text.contains("Invalid blob hash.") {
        failures.push(format!("bad hash: {} {}", bad.status, bad.text));
    }
    let unknown = stack
        .get(&owner, &format!("/api/v1/runs/{run}/blobs/{}", hex(b"never stored")))
        .await?;
    if unknown.status != 404 || !unknown.text.contains("Blob not found.") {
        failures.push(format!("unknown blob: {} {}", unknown.status, unknown.text));
    }
    let foreign = stack
        .get(&other, &format!("/api/v1/runs/{run}/blobs/{digest}"))
        .await?;
    let absent = stack
        .get(&other, &format!("/api/v1/runs/{MISSING}/blobs/{digest}"))
        .await?;
    if foreign.status != 404 || absent.status != 404 || foreign.text != absent.text {
        failures.push(format!(
            "foreign blob read {} {} vs missing {} {}",
            foreign.status, foreign.text, absent.status, absent.text
        ));
    }
    let foreign_write = bytes_post(&stack, &other, &format!("/api/v1/runs/{run}/blobs"), b"x").await?;
    if foreign_write.status != 404 {
        failures.push(format!("foreign blob write: {} {}", foreign_write.status, foreign_write.text));
    }

    let run_uuid = uuid::Uuid::from_bytes(run.parse::<ulid::Ulid>()?.to_bytes());
    let worker = Caller::token(&stack.worker_token(run_uuid, &[project]).await?, project);
    let capture = b"captured artifact";
    let capture_digest = hex(capture);
    let capture_path = format!("/api/v1/runs/{run}/artifacts/content/{capture_digest}");
    let mismatch = stack
        .send(&worker, "PUT", &capture_path, Some(b"other bytes".to_vec()), "application/octet-stream", &[])
        .await?;
    if mismatch.status != 400 || !mismatch.text.contains("does not match its digest") {
        failures.push(format!("digest mismatch: {} {}", mismatch.status, mismatch.text));
    }
    let uploaded = stack
        .send(&worker, "PUT", &capture_path, Some(capture.to_vec()), "application/octet-stream", &[])
        .await?;
    if uploaded.status != 204 {
        failures.push(format!("capture upload: {} {}", uploaded.status, uploaded.text));
    }
    let listing = stack.get(&owner, &format!("/api/v1/runs/{run}/artifacts")).await?;
    if listing.status != 200 || !listing.json["data"].is_array() {
        failures.push(format!("artifact list: {} {}", listing.status, listing.text));
    }

    let archived = stack
        .post(&owner, "/api/v1/runs/archive", &json!({"run_ids":[run]}))
        .await?;
    if archived.status != 200 || archived.json["summary"]["succeeded"] != 1 {
        failures.push(format!("archive: {} {}", archived.status, archived.text));
    }
    let blocked = bytes_post(&stack, &owner, &format!("/api/v1/runs/{run}/blobs"), b"late").await?;
    if blocked.status != 409 || !blocked.text.contains("is archived") {
        failures.push(format!("blob write to archived run: {} {}", blocked.status, blocked.text));
    }
    let kept = stack
        .get(&owner, &format!("/api/v1/runs/{run}/blobs/{digest}"))
        .await?;
    if kept.status != 200 || kept.bytes != payload {
        failures.push(format!("archived run lost its blob: {}", kept.status));
    }
    let restored = stack
        .post(&owner, "/api/v1/runs/unarchive", &json!({"run_ids":[run]}))
        .await?;
    if restored.status != 200 || restored.json["summary"]["succeeded"] != 1 {
        failures.push(format!("unarchive: {} {}", restored.status, restored.text));
    }
    let again = bytes_post(&stack, &owner, &format!("/api/v1/runs/{run}/blobs"), b"again").await?;
    if again.status != 200 || again.json["hash"] != hex(b"again") {
        failures.push(format!("blob write after unarchive: {} {}", again.status, again.text));
    }

    let deleted = stack
        .post(&owner, "/api/v1/runs/delete", &json!({"run_ids":[run],"force":true}))
        .await?;
    if deleted.status != 200 || deleted.json["summary"]["succeeded"] != 1 {
        failures.push(format!("delete: {} {}", deleted.status, deleted.text));
    }
    let gone = stack
        .get(&owner, &format!("/api/v1/runs/{run}/blobs/{digest}"))
        .await?;
    if gone.status != 404 {
        failures.push(format!("blob after run delete: {} {}", gone.status, gone.text));
    }
    let gone_list = stack.get(&owner, &format!("/api/v1/runs/{run}/artifacts")).await?;
    if gone_list.status != 404 {
        failures.push(format!("artifacts after run delete: {} {}", gone_list.status, gone_list.text));
    }
    let late_capture = stack
        .send(&worker, "PUT", &capture_path, Some(capture.to_vec()), "application/octet-stream", &[])
        .await?;
    if late_capture.status == 204 {
        failures.push("a capture was stored for a deleted run".to_owned());
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
