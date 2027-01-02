use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Stack};

fn typed_501(operation: &str, slice: &str) -> Value {
    json!({"errors":[{
        "status": 501,
        "title": "Not Implemented",
        "detail": format!("{operation} is not implemented"),
        "code": "not_implemented",
        "meta": {"operation": operation, "slice": slice},
    }]})
}

fn check(call: &Call, operation: &str, slice: &str, path: &str, failures: &mut Vec<String>) {
    let expected = typed_501(operation, slice);
    if call.status != 501 || call.json != expected {
        failures.push(format!(
            "{path}: expected 501 {}\n  got {} {}",
            expected, call.status, call.text
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn pinned_system_attach_and_authenticated_github_contracts() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("misc-retired").await?;
    let caller = Caller::token(&stack.token(&[project]).await?, project);
    for (operation, path) in [
        ("getSystemInfo", "/api/v1/system/info"),
        ("getSystemResources", "/api/v1/system/resources"),
        ("getSystemIntegrations", "/api/v1/system/integrations"),
        ("getSystemDiskUsage", "/api/v1/system/df"),
        ("getSystemRepairRuns", "/api/v1/system/repair/runs"),
        ("retrieveServerSettings", "/api/v1/settings"),
    ] {
        let call = stack.get(&caller, path).await?;
        anyhow::ensure!(call.status == 200 && call.json.is_object(), "{operation}: {} {}", call.status, call.text);
    }
    let (status, headers) = stack.probe_headers(&caller, "GET", "/api/v1/attach", None).await?;
    anyhow::ensure!(status == 200, "attach returned {status}");
    anyhow::ensure!(headers.get("content-type").and_then(|value| value.to_str().ok())
        == Some("text/event-stream"), "attach did not return an event stream");
    let call = stack.post(&caller, "/api/v1/system/prune/runs", &json!({})).await?;
    anyhow::ensure!(call.status == 200 && call.json["dry_run"] == true, "prune dry run returned {} {}", call.status, call.text);
    let call = stack.post(&caller, "/api/v1/webhooks/github", &json!({"zen": "test"})).await?;
    anyhow::ensure!(call.status == 401, "unsigned webhook returned {}", call.status);
    let repo = stack.get(&caller, "/api/v1/repos/github/scarlett/factory").await?;
    anyhow::ensure!((repo.status == 200 && repo.json["accessible"] == false) ||
        (repo.status == 503 && repo.json["errors"][0]["detail"] == "GitHub integration unavailable."),
        "unbound repository returned {} {}", repo.status, repo.text);

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn install_routes_are_pinned_typed_501_and_finish_stays_last() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = Caller::local();
    let mut failures = Vec::new();
    let body = json!({});

    let get = stack.get(&caller, "/install/session").await?;
    check(&get, "getInstallSession", "FB02", "/install/session", &mut failures);

    for (operation, path) in [
        ("testInstallLlmCredentials", "/install/llm/test"),
        ("testInstallObjectStore", "/install/object-store/test"),
        ("testInstallSandbox", "/install/sandbox/test"),
        ("testInstallGithubToken", "/install/github/token/test"),
        ("createInstallGithubAppManifest", "/install/github/app/manifest"),
    ] {
        let call = stack.post(&caller, path, &body).await?;
        check(&call, operation, "FB02", path, &mut failures);
    }

    for (operation, path) in [
        ("putInstallLlm", "/install/llm"),
        ("putInstallServer", "/install/server"),
        ("putInstallObjectStore", "/install/object-store"),
        ("putInstallSandbox", "/install/sandbox"),
        ("putInstallGithubToken", "/install/github/token"),
    ] {
        let call = stack.put(&caller, path, &body).await?;
        check(&call, operation, "FB02", path, &mut failures);
    }

    let redirect = stack.get(&caller, "/install/github/app/redirect?code=abc&state=xyz").await?;
    check(&redirect, "completeInstallGithubAppRedirect", "FB02", "/install/github/app/redirect", &mut failures);

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));

    let finish = stack.post(&caller, "/install/finish", &body).await?;
    check(&finish, "finishInstall", "FB02", "/install/finish", &mut failures);
    let health = stack.get(&caller, "/api/v1/health").await?;
    anyhow::ensure!(health.status == 200, "server unusable after install finish: {} {}", health.status, health.text);

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
