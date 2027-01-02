use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::e2e_support::{Call, Caller, Stack};

const MANIFEST: &str = "version: scarlett/v1\nname: petri\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n";

fn code(call: &Call) -> &str {
    call.json["errors"][0]["code"].as_str().unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn record(seq: u64, text: &str) -> Value {
    json!({"seq": seq, "recorded_at": 1000 + seq,
        "record": {"seq": seq, "recorded_at": 1000 + seq, "note": text}})
}

fn base(run: &str, tail: &str) -> String {
    format!("/api/v1/runs/{run}/petri/{tail}")
}

async fn worker(stack: &Stack, run: &str, project: Uuid) -> anyhow::Result<Caller> {
    let run_uuid = Uuid::from_bytes(run.parse::<ulid::Ulid>()?.to_bytes());
    Ok(Caller::token(&stack.worker_token(run_uuid, &[project]).await?, project))
}

async fn put_bytes(stack: &Stack, caller: &Caller, path: &str, body: &[u8]) -> anyhow::Result<Call> {
    stack
        .send(caller, "POST", path, Some(body.to_vec()), "application/octet-stream", &[])
        .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn two_workers_compete_for_the_run_record_lease_and_a_foreign_project_sees_nothing()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("petri-owner").await?;
    let user = Caller::token(&stack.token(&[project]).await?, project);
    let foreign_project = stack.project("petri-other").await?;
    let created = stack
        .post(
            &user,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"w.yaml"},
                "workflows":{"w.yaml":{"source":MANIFEST,"files":{}}}}),
        )
        .await?;
    anyhow::ensure!(created.status == 201, "create run: {} {}", created.status, created.text);
    let run = created.json["id"].as_str().unwrap_or_default().to_owned();
    let first = worker(&stack, &run, project).await?;
    let second = worker(&stack, &run, project).await?;
    let mut failures = Vec::new();
    macro_rules! check {
        ($cond:expr, $($msg:tt)+) => {
            if !$cond {
                failures.push(format!($($msg)+));
            }
        };
    }

    let as_user = stack.post(&user, &base(&run, "open"), &json!({"access":"create","owner":"a"})).await?;
    check!(as_user.status != 200, "user open: {} {}", as_user.status, as_user.text);

    let no_owner = stack.post(&first, &base(&run, "open"), &json!({"access":"create"})).await?;
    check!(no_owner.status == 400, "create without owner: {} {}", no_owner.status, no_owner.text);
    let read_first = stack.post(&first, &base(&run, "open"), &json!({"access":"read"})).await?;
    check!(read_first.status == 404 && code(&read_first) == "petri_run_not_found", "read before create: {} {}", read_first.status, read_first.text);

    let opened = stack.post(&first, &base(&run, "open"), &json!({"access":"create","owner":"worker-a"})).await?;
    check!(
        opened.status == 200 && opened.json["locator"] == format!("Scarlett database, run `{}`", Uuid::from_bytes(run.parse::<ulid::Ulid>()?.to_bytes())),
        "create lease: {} {}",
        opened.status,
        opened.text
    );
    let again = stack.post(&first, &base(&run, "open"), &json!({"access":"create","owner":"worker-b"})).await?;
    check!(again.status == 409 && code(&again) == "petri_run_exists", "second create: {} {}", again.status, again.text);
    let contested = stack.post(&second, &base(&run, "open"), &json!({"access":"write","owner":"worker-b"})).await?;
    check!(
        contested.status == 409
            && code(&contested) == "petri_run_leased"
            && contested.json["errors"][0]["meta"]["owner"] == "worker-a",
        "competing write open: {} {}",
        contested.status,
        contested.text
    );
    let same = stack.post(&first, &base(&run, "open"), &json!({"access":"write","owner":"worker-a"})).await?;
    check!(same.status == 200, "the holder reopens: {} {}", same.status, same.text);

    let log = base(&run, "logs/coordinator/records");
    let appended = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[record(0, "zero"), record(1, "one")]}))
        .await?;
    check!(appended.status == 204, "append: {} {}", appended.status, appended.text);
    let replay = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[record(0, "zero"), record(2, "two")]}))
        .await?;
    check!(replay.status == 204, "an identical replay plus the next record: {} {}", replay.status, replay.text);
    let changed = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[record(1, "different")]}))
        .await?;
    check!(changed.status == 409 && code(&changed) == "petri_record_conflict", "changed record: {} {}", changed.status, changed.text);
    let gap = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[record(9, "gap")]}))
        .await?;
    check!(gap.status == 409 && code(&gap) == "petri_record_conflict" && gap.json["errors"][0]["meta"]["seq"] == 9, "gap: {} {}", gap.status, gap.text);
    let mismatch = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[{"seq":3,"recorded_at":1,"record":{"seq":4,"recorded_at":1}}]}))
        .await?;
    check!(mismatch.status == 400, "outer and embedded seq differ: {} {}", mismatch.status, mismatch.text);
    let intruder = stack
        .post(&second, &log, &json!({"owner":"worker-b","records":[record(3, "stolen")]}))
        .await?;
    check!(intruder.status == 409 && code(&intruder) == "petri_stale_owner", "append without the lease: {} {}", intruder.status, intruder.text);
    let bad_log = stack
        .post(&first, &base(&run, "logs/nonsense/records"), &json!({"owner":"worker-a","records":[]}))
        .await?;
    check!(bad_log.status == 400, "unknown log: {} {}", bad_log.status, bad_log.text);
    let listed = stack.get(&first, &log).await?;
    let seqs: Vec<&Value> = listed.json["records"]
        .as_array()
        .map(|records| records.iter().map(|record| &record["seq"]).collect())
        .unwrap_or_default();
    check!(listed.status == 200 && seqs == [&json!(0), &json!(1), &json!(2)], "records after the attempts: {} {}", listed.status, listed.text);
    check!(listed.json["records"][1]["record"]["note"] == "one", "the conflicting write did not replace record 1: {}", listed.text);

    let payload = b"petri blob";
    let digest = hex(payload);
    let stored = put_bytes(&stack, &first, &format!("{}?owner=worker-a", base(&run, "blobs")), payload).await?;
    check!(stored.status == 200 && stored.json["hash"] == digest, "blob write: {} {}", stored.status, stored.text);
    let refused = put_bytes(&stack, &second, &format!("{}?owner=worker-b", base(&run, "blobs")), b"other").await?;
    check!(refused.status == 409 && code(&refused) == "petri_stale_owner", "blob write without the lease: {} {}", refused.status, refused.text);
    let read = stack.get(&second, &base(&run, &format!("blobs/{digest}"))).await?;
    check!(read.status == 200 && read.bytes == payload, "blob read: {} {}", read.status, read.text);
    let bad_hash = stack.get(&first, &base(&run, "blobs/zz")).await?;
    check!(bad_hash.status == 400, "bad blob hash: {} {}", bad_hash.status, bad_hash.text);
    let unknown = stack.get(&first, &base(&run, &format!("blobs/{}", hex(b"unknown")))).await?;
    check!(unknown.status == 404 && code(&unknown) == "petri_blob_not_found", "unknown blob: {} {}", unknown.status, unknown.text);

    let released = stack.post(&first, &base(&run, "release"), &json!({"owner":"worker-b"})).await?;
    check!(released.status == 204, "release by a non-holder is a no-op: {}", released.status);
    let still = stack.post(&second, &base(&run, "open"), &json!({"access":"write","owner":"worker-b"})).await?;
    check!(still.status == 409 && code(&still) == "petri_run_leased", "a non-holder's release kept the lease: {} {}", still.status, still.text);
    let released = stack.post(&first, &base(&run, "release"), &json!({"owner":"worker-a"})).await?;
    check!(released.status == 204, "release: {} {}", released.status, released.text);
    let late = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[record(3, "late")]}))
        .await?;
    check!(late.status == 409 && code(&late) == "petri_stale_owner", "append after release: {} {}", late.status, late.text);
    let taken = stack.post(&second, &base(&run, "open"), &json!({"access":"write","owner":"worker-b"})).await?;
    check!(taken.status == 200, "takeover after release: {} {}", taken.status, taken.text);
    let stale = stack
        .post(&first, &log, &json!({"owner":"worker-a","records":[record(3, "stale")]}))
        .await?;
    check!(stale.status == 409 && code(&stale) == "petri_stale_owner", "the old holder is fenced out: {} {}", stale.status, stale.text);
    let fresh = stack
        .post(&second, &log, &json!({"owner":"worker-b","records":[record(3, "new owner")]}))
        .await?;
    check!(fresh.status == 204, "new holder appends: {} {}", fresh.status, fresh.text);

    let bad_kind = stack.post(&first, &base(&run, "platform-records"), &json!({"record":{"kind":"not-a-kind"}})).await?;
    check!(bad_kind.status == 400, "unknown platform kind: {} {}", bad_kind.status, bad_kind.text);
    let no_kind = stack.post(&first, &base(&run, "platform-records"), &json!({"record":{}})).await?;
    check!(no_kind.status == 400, "platform record without kind: {} {}", no_kind.status, no_kind.text);
    let one = stack
        .post(&first, &base(&run, "platform-records"), &json!({"record":{"kind":"run.notice","text":"hello"},"execution":1,"firing":2}))
        .await?;
    check!(
        one.status == 200 && one.json["seq"] == 1 && one.json["execution"] == 1 && one.json["firing"] == 2,
        "platform append: {} {}",
        one.status,
        one.text
    );
    let two = stack
        .post(&second, &base(&run, "platform-records"), &json!({"record":{"kind":"run.title","title":"T"},"execution":1}))
        .await?;
    check!(two.status == 200 && two.json["seq"] == 2 && two.json["execution"].is_null(), "platform append without a firing: {} {}", two.status, two.text);
    let all = stack.get(&first, &base(&run, "platform-records")).await?;
    check!(all.json["records"].as_array().map(Vec::len) == Some(2), "platform list: {}", all.text);
    let only = stack.get(&first, &format!("{}?kind=run.title", base(&run, "platform-records"))).await?;
    check!(
        only.json["records"].as_array().map(Vec::len) == Some(1) && only.json["records"][0]["seq"] == 2,
        "platform list by kind: {}",
        only.text
    );

    let stranger = worker(&stack, &run, foreign_project).await?;
    let nobody = Caller::token(
        &stack
            .worker_token(Uuid::new_v4(), &[foreign_project])
            .await?,
        foreign_project,
    );
    let missing = Uuid::new_v4();
    let stranger_missing = Caller::token(&stack.worker_token(missing, &[foreign_project]).await?, foreign_project);
    let absent = format!("/api/v1/runs/{missing}/petri/");
    for (method, tail, body) in [
        ("POST", "open", Some(json!({"access":"read"}))),
        ("GET", "logs/coordinator/records", None),
        ("GET", "platform-records", None),
        ("POST", "platform-records", Some(json!({"record":{"kind":"run.notice"}}))),
        ("POST", "release", Some(json!({"owner":"worker-b"}))),
    ] {
        let real = stack.call(&stranger, method, &base(&run, tail), body.as_ref()).await?;
        let none = stack.call(&stranger_missing, method, &format!("{absent}{tail}"), body.as_ref()).await?;
        check!(
            real.status == 404 && none.status == 404 && real.json["errors"][0]["code"] == none.json["errors"][0]["code"],
            "{method} {tail} from another project: {} {} vs missing {} {}",
            real.status,
            real.text,
            none.status,
            none.text
        );
    }
    let foreign_blob = stack.get(&stranger, &base(&run, &format!("blobs/{digest}"))).await?;
    check!(foreign_blob.status == 404 && foreign_blob.bytes != payload, "foreign blob read: {} {}", foreign_blob.status, foreign_blob.text);
    let wrong_run = stack.get(&nobody, &base(&run, "logs/coordinator/records")).await?;
    check!(wrong_run.status >= 400 && wrong_run.status != 200, "a worker of another run read this run's log: {}", wrong_run.status);
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
