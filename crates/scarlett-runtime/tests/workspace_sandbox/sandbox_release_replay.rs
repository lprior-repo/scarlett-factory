use std::error::Error;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

use scarlett_runtime::workspace_sandbox::sandbox_release::{
    LifecycleCallOutcome, ProcessMemo, ReleaseOptions, SandboxFailure, SandboxIdentity,
    SandboxLifecycle, SandboxProvider, SandboxStatus, SessionRef, SessionSandboxMemo,
    destroy_detached_session_sandbox, reclaim_deleted_session_sandbox, release_session_sandbox,
    stop_detached_session_sandbox,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture(name: &str) -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/workspace/fixtures")
        .join(name.replace(".json", ".yaml"));
    fixture_yaml::read(path)
}

fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("missing string {key}").into())
}

#[derive(Debug, Default)]
struct CallLog {
    calls: Vec<String>,
    identities: Vec<Value>,
}

fn lock(log: &Mutex<CallLog>) -> MutexGuard<'_, CallLog> {
    log.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[derive(Debug, Clone)]
struct SandboxConfig {
    status: String,
    destroy: Option<Value>,
    wrapped_destroy: Option<Value>,
    stop: Option<Value>,
    wrapped_stop: Option<Value>,
}

fn config_from(value: &Value) -> SandboxConfig {
    let method = |key: &str| value.get(key).filter(|v| !v.is_null()).cloned();
    SandboxConfig {
        status: value["status"].as_str().unwrap_or_default().to_owned(),
        destroy: method("destroy"),
        wrapped_destroy: method("_destroy"),
        stop: method("stop"),
        wrapped_stop: method("_stop"),
    }
}

#[derive(Debug)]
struct FakeSandbox {
    config: SandboxConfig,
    log: Arc<Mutex<CallLog>>,
}

impl FakeSandbox {
    fn record(&self, name: &str, outcome: &Option<Value>) -> Option<LifecycleCallOutcome> {
        let outcome = outcome.as_ref()?;
        lock(&self.log).calls.push(name.to_owned());
        if outcome.as_str() == Some("ok") {
            return Some(LifecycleCallOutcome::Success);
        }
        Some(LifecycleCallOutcome::Failure(SandboxFailure {
            message: outcome["message"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_default(),
            status: outcome["status"].as_i64(),
            code: outcome["code"].as_str().map(str::to_owned),
        }))
    }
}

impl SandboxLifecycle for FakeSandbox {
    fn status(&self) -> SandboxStatus {
        SandboxStatus::from_wire(&self.config.status)
    }

    fn plain_destroy(&self) -> Option<LifecycleCallOutcome> {
        self.record("destroy", &self.config.destroy)
    }

    fn wrapped_destroy(&self) -> Option<LifecycleCallOutcome> {
        self.record("_destroy", &self.config.wrapped_destroy)
    }

    fn plain_stop(&self) -> Option<LifecycleCallOutcome> {
        self.record("stop", &self.config.stop)
    }

    fn wrapped_stop(&self) -> Option<LifecycleCallOutcome> {
        self.record("_stop", &self.config.wrapped_stop)
    }
}

#[derive(Debug)]
struct FakeProvider {
    created: SandboxConfig,
    log: Arc<Mutex<CallLog>>,
}

impl SandboxProvider for FakeProvider {
    fn create(&self, identity: &SandboxIdentity) -> Arc<dyn SandboxLifecycle> {
        {
            let mut log = lock(&self.log);
            log.calls.push("create".to_owned());
            log.identities.push(json!({
                "sessionId": identity.session_id,
                "sandboxId": identity.sandbox_id,
                "getRepositoryAccess": null,
                "opts": {},
            }));
        }
        Arc::new(FakeSandbox {
            config: self.created.clone(),
            log: Arc::clone(&self.log),
        })
    }
}

fn result_to_value(result: &Result<(), SandboxFailure>) -> Value {
    match result {
        Ok(()) => json!({ "ok": true }),
        Err(failure) => {
            let mut obj = json!({ "ok": false, "message": failure.message });
            if let Some(status) = failure.status {
                obj["status"] = json!(status);
            }
            if let Some(code) = &failure.code {
                obj["code"] = json!(code);
            }
            obj
        }
    }
}

#[test]
fn sandbox_release_matches_original() -> TestResult {
    let cases = fixture("sandbox_release.yaml")?;
    let cases = cases.as_array().ok_or("cases array")?;
    let mut checked = 0;
    for case in cases {
        let label = str_of(case, "label")?;
        let export = str_of(case, "export")?;
        let session_id = str_of(case, "sessionId")?;
        let session = &case["session"];
        let session_ref = SessionRef {
            id: str_of(session, "id")?.to_owned(),
            sandbox_id: session["sandboxId"].as_str().map(str::to_owned),
        };
        let seed_memo = case["seedMemo"].as_bool().ok_or("seedMemo")?;
        let expected = &case["expected"];

        let log = Arc::new(Mutex::new(CallLog::default()));
        let mut memo = ProcessMemo::new();
        if seed_memo {
            memo.seed(
                session_id,
                Arc::new(FakeSandbox {
                    config: config_from(&case["sandbox"]),
                    log: Arc::clone(&log),
                }),
            );
        }

        let result = match export {
            "release" => {
                let destroy = case["destroy"].as_bool().ok_or("destroy")?;
                release_session_sandbox(
                    &mut memo,
                    &ReleaseOptions {
                        session_id: session_id.to_owned(),
                        destroy,
                    },
                )
            }
            "reclaimDeleted" => reclaim_deleted_session_sandbox(&mut memo, &session_ref),
            "destroyDetached" => {
                let provider = FakeProvider {
                    created: config_from(&case["created"]),
                    log: Arc::clone(&log),
                };
                destroy_detached_session_sandbox(&provider, &session_ref)
            }
            "stopDetached" => {
                let provider = FakeProvider {
                    created: config_from(&case["created"]),
                    log: Arc::clone(&log),
                };
                stop_detached_session_sandbox(&provider, &session_ref)
            }
            other => return Err(format!("unknown export {other}").into()),
        };

        let memo_after = memo.peek(session_id).is_some();
        let actual = {
            let log = lock(&log);
            json!({
                "result": result_to_value(&result),
                "calls": log.calls.clone(),
                "memoAfter": memo_after,
                "createIdentities": log.identities.clone(),
            })
        };
        if actual != *expected {
            return Err(format!("{label}:\n  actual   {actual}\n  expected {expected}").into());
        }
        checked += 1;
    }
    if checked == 0 {
        return Err("no cases checked".into());
    }
    Ok(())
}
