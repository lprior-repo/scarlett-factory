use std::io::Read;
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::sandbox_tool_runner::RUN_CARGO_TEST;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::runtime::Handle;

use super::factory_turn_checkout::Checkout;

pub(super) const READ: &str = "factory_read_file";
pub(super) const APPLY: &str = "factory_apply_patch";
pub(super) const PUBLISH: &str = "factory_publish";

pub(super) struct Repository {
    checkout: Checkout,
    pool: PgPool,
    run: String,
    checked_tree: Option<CheckedTree>,
    published: bool,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, PartialEq, Eq)]
struct CheckedTree {
    tree: String,
    result: CheckedResult,
}

#[derive(Debug, PartialEq, Eq)]
enum CheckedResult {
    Passed { package: String, tests: u64 },
    Failed { package: String, exit_code: i64 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish<'a> {
    repository: &'a str,
    branch: &'a str,
    tree: &'a str,
    message: &'a str,
}

impl Repository {
    pub(super) fn new(
        checkout: Checkout,
        pool: PgPool,
        run: &str,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            checkout,
            pool,
            run: run.into(),
            checked_tree: None,
            published: false,
            cancel,
        }
    }

    async fn writable(&self) -> Result<bool, FactoryError> {
        if self.cancel.load(Ordering::Relaxed)
            || self.checkout.publish_branch().is_none()
            || !self
                .checkout
                .publication_lease_current()
                .await
                .map_err(|_| FactoryError::new("Cannot verify the durable publication lease"))?
        {
            return Ok(false);
        }
        sqlx::query_scalar(
            "SELECT EXISTS (
             SELECT 1 FROM factory_open_runs r
             JOIN factory_run_bindings b ON b.id::text=r.binding_id AND b.org_id=r.org_id
                AND b.factory_project_id=r.factory_project_id AND b.work_item_id=r.work_item_id
                AND b.thread_id=r.thread_id AND b.session_id=r.session_id
             JOIN scarlett_threads t ON t.id=b.thread_id AND t.\"resourceId\"=b.resource_id
             WHERE r.kickoff_id=$1 AND r.org_id='local' AND r.started_by='local'
               AND r.ended_at IS NULL AND r.closed_at IS NULL AND r.role='work' AND b.role='work'
               AND b.status='active' AND b.stop_requested_at IS NULL AND b.resource_id=b.factory_project_id
               AND t.metadata->>'factoryProjectRepositoryId' IS NOT DISTINCT FROM $2::text
               AND ($2 IS NULL OR EXISTS (
                 SELECT 1 FROM factory_project_repositories p
                 JOIN factory_project_source_control_connections c ON c.id::text=p.connection_id
                 WHERE p.id::text=$2 AND c.factory_project_id=b.factory_project_id)))"
        )
        .bind(&self.run)
        .bind(self.checkout.repository_id())
        .fetch_one(&self.pool)
        .await
        .map_err(|_| FactoryError::new("Cannot verify the active repository binding"))
    }

    pub(super) async fn schemas(&self, tools: &mut Vec<Value>) -> Result<(), FactoryError> {
        let tool = |name, description, properties: Value| {
            let required = properties
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys())
                .collect::<Vec<_>>();
            json!({"type":"function","function":{"name":name,"description":description,
                "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}})
        };
        tools.push(tool(
            READ,
            "Read a UTF-8 file up to 64 KiB from the checked out repository.",
            json!({"path":{"type":"string"}}),
        ));
        if self.writable().await? {
            tools.push(tool(APPLY,"Apply one unified diff to tracked files. This checkout admits one patch only; a failed unfiltered root run_cargo_test is terminal and cannot be repaired in-place. Obtain independent verification for a passing tree before publishing.",json!({"patch":{"type":"string"}})));
            tools.push(tool(PUBLISH,"Publish the exact approved and verified tree as a new branch.",json!({
                "repository":{"type":"string","enum":[self.checkout.remote_url()]},
                "branch":{"type":"string","enum":[self.checkout.publish_branch()]},
                "tree":{"type":"string","description":"Tree hash returned by factory_apply_patch"},
                "message":{"type":"string","description":"Commit message"}
            })));
        }
        Ok(())
    }

    pub(super) fn record_build(
        &mut self,
        name: &str,
        args: &Value,
        result: &Result<Value, FactoryError>,
    ) {
        self.checked_tree = next_checked_tree(
            self.checked_tree.take(),
            self.checkout.applied_tree(),
            name,
            args,
            result,
        );
    }

    pub(super) fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        let argument = |key: &str| {
            args[key]
                .as_str()
                .filter(|_| args.as_object().is_some_and(|object| object.len() == 1))
                .ok_or_else(|| FactoryError::new(format!("Expected only {key}")))
        };
        if name == READ {
            return read_file(&self.checkout.roots.worktree, argument("path")?);
        }
        if !Handle::current().block_on(self.writable())? {
            return Err(FactoryError::new("No active writable repository binding"));
        }
        if name == APPLY {
            if let Some(message) = self
                .checked_tree
                .as_ref()
                .and_then(CheckedTree::apply_rejection)
            {
                return Err(FactoryError::new(message));
            }
            if self.checked_tree.is_some() {
                return Err(FactoryError::new(
                    "This checkout already has terminal test evidence and cannot be patched again",
                ));
            }
            let tree = self
                .checkout
                .apply_patch(argument("patch")?)
                .map_err(FactoryError::new)?;
            self.checked_tree = None;
            return Ok(
                json!({"status":"applied","tree":tree,"artifact_id":self.checkout.artifact_id(),"repository":self.checkout.remote_url(),"branch":self.checkout.publish_branch()}),
            );
        }
        let input =
            Publish::deserialize(args).map_err(|error| FactoryError::new(error.to_string()))?;
        let Some((tree, package, passed)) = self
            .checked_tree
            .as_ref()
            .and_then(CheckedTree::publish_evidence)
        else {
            let message = self
                .checked_tree
                .as_ref()
                .and_then(CheckedTree::publish_rejection)
                .unwrap_or_else(|| {
                    "Publishing requires a successful unfiltered test run with positive test evidence".to_owned()
                });
            return Err(FactoryError::new(message));
        };
        if name != PUBLISH
            || tree != input.tree
            || self.checkout.remote_url() != Some(input.repository)
        {
            return Err(FactoryError::new(
                "Only the verified tree and configured destination may be published",
            ));
        }
        if self.published {
            return Err(FactoryError::new(
                "this checkout has already published its approved branch",
            ));
        }
        self.checkout
            .require_receipt(tree, input.branch, package, passed)
            .map_err(FactoryError::new)?;
        let mut lease_fence = Handle::current()
            .block_on(self.checkout.reserve_publication_lease())
            .map_err(FactoryError::new)?;
        let commit = self
            .checkout
            .publish(input.tree, input.branch, input.message, || {
                let binding = Handle::current().block_on(async {
                    tokio::time::timeout(Duration::from_secs(2), self.writable()).await
                });
                let lease_current = Handle::current().block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        self.checkout.refresh_publication_lease(&mut lease_fence),
                    )
                    .await
                });
                matches!(binding, Ok(Ok(true)))
                    && matches!(lease_current, Ok(Ok(true)))
                    && !self.cancel.load(Ordering::Relaxed)
            })
            .map_err(FactoryError::new)?;
        self.published = true;
        self.checked_tree = None;
        Ok(json!({"status":"published","branch":input.branch,"commit":commit,"tree":input.tree}))
    }
}

impl CheckedTree {
    fn apply_rejection(&self) -> Option<String> {
        let CheckedResult::Failed { package, exit_code } = &self.result else {
            return None;
        };
        Some(format!(
            "The final checked tree {} failed unfiltered tests for package {package} (exit code {exit_code}); this single-apply checkout cannot be edited again.",
            self.tree
        ))
    }

    fn publish_rejection(&self) -> Option<String> {
        let CheckedResult::Failed { package, exit_code } = &self.result else {
            return None;
        };
        Some(format!(
            "The final checked tree {} failed unfiltered tests for package {package} (exit code {exit_code}) and cannot be published.",
            self.tree
        ))
    }

    fn publish_evidence(&self) -> Option<(&str, &str, u64)> {
        match &self.result {
            CheckedResult::Passed { package, tests } => {
                Some((&self.tree, package.as_str(), *tests))
            }
            CheckedResult::Failed { .. } => None,
        }
    }
}

fn next_checked_tree(
    previous: Option<CheckedTree>,
    tree: Option<&str>,
    name: &str,
    args: &Value,
    result: &Result<Value, FactoryError>,
) -> Option<CheckedTree> {
    if name != RUN_CARGO_TEST {
        return previous;
    }
    let failed = previous
        .as_ref()
        .is_some_and(|checked| matches!(&checked.result, CheckedResult::Failed { .. }));
    if failed {
        return previous;
    }
    tree.and_then(|tree| checked_tree(tree, name, args, result))
}

fn checked_tree(
    tree: &str,
    name: &str,
    args: &Value,
    result: &Result<Value, FactoryError>,
) -> Option<CheckedTree> {
    if name != RUN_CARGO_TEST || !args["filter"].is_null() || !args["directory"].is_null() {
        return None;
    }
    let package = args["package"].as_str()?.to_owned();
    let result = result.as_ref().ok()?;
    let result = if let Some(tests) = test_count(name, args, result) {
        CheckedResult::Passed { package, tests }
    } else if result["status"] == "failed" {
        let exit_code = result["exit_code"].as_i64().filter(|code| *code != 0)?;
        CheckedResult::Failed { package, exit_code }
    } else {
        return None;
    };
    Some(CheckedTree {
        tree: tree.to_owned(),
        result,
    })
}

// Tool output is an additional signal. An independent operator receipt is mandatory.
fn test_count(name: &str, args: &Value, result: &Value) -> Option<u64> {
    if name != RUN_CARGO_TEST
        || !args["filter"].is_null()
        || !args["directory"].is_null()
        || result["status"] != "succeeded"
        || result["exit_code"] != 0
    {
        return None;
    }
    scarlett_core::verification::passed_tests(result["stdout"].as_str()?)
}

#[test]
fn publication_requires_real_test_counts() {
    let ok = json!({"status":"succeeded","exit_code":0,"stdout":"test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"});
    assert_eq!(test_count(RUN_CARGO_TEST, &json!({}), &ok), Some(1));
    assert_eq!(test_count("run_cargo_check", &json!({}), &ok), None);
    assert_eq!(
        test_count("run_cargo_test", &json!({"filter":"x"}), &ok),
        None
    );
    for n in [
        "0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
        "1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
        "1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s",
    ] {
        let mut result = ok.clone();
        result["stdout"] = json!(format!("test result: ok. {n}"));
        assert_eq!(test_count("run_cargo_test", &json!({}), &result), None);
    }
}

#[cfg(test)]
mod checked_tree_tests {
    use super::*;

    #[test]
    fn failed_final_test_blocks_edit_and_publish() {
        let result = Ok(
            json!({"status":"failed","exit_code":101,"stdout":"test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
        );
        let state = next_checked_tree(
            None,
            Some("tree-final"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &result,
        )
        .expect("a completed final failed test must be retained");
        assert_eq!(
            state.apply_rejection().as_deref(),
            Some(
                "The final checked tree tree-final failed unfiltered tests for package workspace (exit code 101); this single-apply checkout cannot be edited again."
            )
        );
        assert_eq!(
            state.publish_rejection().as_deref(),
            Some(
                "The final checked tree tree-final failed unfiltered tests for package workspace (exit code 101) and cannot be published."
            )
        );
        assert!(state.publish_evidence().is_none());
    }

    #[test]
    fn later_incomplete_attempt_keeps_terminal_failed_tree_unverified() {
        let failed = Ok(
            json!({"status":"failed","exit_code":101,"stdout":"test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
        );
        let incomplete = Ok(json!({"status":"timed_out","exit_code":null}));
        let state = next_checked_tree(
            None,
            Some("tree-final"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &failed,
        )
        .expect("completed failure is terminal");
        let state = next_checked_tree(
            Some(state),
            Some("tree-final"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &incomplete,
        )
        .expect("incomplete retry cannot erase final failure");
        assert!(state.apply_rejection().is_some());
        assert!(state.publish_evidence().is_none());
    }

    #[test]
    fn passed_tree_allows_publish_evidence_but_is_terminal_for_edits() {
        let passed = Ok(
            json!({"status":"succeeded","exit_code":0,"stdout":"test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
        );
        let state = next_checked_tree(
            None,
            Some("tree-good"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &passed,
        )
        .expect("successful root test should check tree");
        assert_eq!(
            state.publish_evidence(),
            Some(("tree-good", "workspace", 2))
        );
        assert!(
            next_checked_tree(
                Some(state),
                Some("tree-good"),
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &passed
            )
            .is_some()
        );
    }

    #[test]
    fn interrupted_test_never_reports_a_checked_tree() {
        for status in ["timed_out", "cancelled", "output_limit"] {
            let result = Ok(
                json!({"status":status,"exit_code":null,"stdout":"test result: FAILED. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
            );
            assert!(
                checked_tree(
                    "tree",
                    RUN_CARGO_TEST,
                    &json!({"package":"workspace"}),
                    &result
                )
                .is_none(),
                "{status}"
            );
        }
        let passed = Ok(
            json!({"status":"succeeded","exit_code":0,"stdout":"test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
        );
        let previous = next_checked_tree(
            None,
            Some("tree"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &passed,
        )
        .expect("completed success is recorded");
        let interrupted = Ok(json!({"status":"timed_out","exit_code":null}));
        assert!(
            next_checked_tree(
                Some(previous),
                Some("tree"),
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &interrupted
            )
            .is_none()
        );
        let worker_failure = Err(FactoryError::new("worker stopped"));
        assert!(
            checked_tree(
                "tree",
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &worker_failure
            )
            .is_none()
        );
    }
}

fn read_file(root: &Path, path: &str) -> Result<Value, FactoryError> {
    let invalid = || FactoryError::new("Expected a regular repository file up to 64 KiB");
    let mut file = root.to_owned();
    for part in Path::new(path).components() {
        let Component::Normal(segment) = part else {
            return Err(invalid());
        };
        if segment.eq_ignore_ascii_case(".git") {
            return Err(invalid());
        }
        file.push(segment);
        if file.is_symlink() {
            return Err(invalid());
        }
    }
    if !file.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    std::fs::File::open(file)
        .map_err(|_| invalid())?
        .take(65537)
        .read_to_string(&mut text)
        .map_err(|_| invalid())?;
    if text.len() > 65536 || text.contains('\0') {
        return Err(invalid());
    }
    Ok(json!({"path":path,"content":text}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_is_limited_to_small_checkout_files() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        std::fs::create_dir(dir.join(".git"))?;
        std::fs::write(dir.join(".git/config"), "private")?;
        std::fs::write(dir.join("large"), vec![b'x'; 65537])?;
        std::fs::write(dir.join("file"), "visible")?;
        std::os::unix::fs::symlink(".git", dir.join("alias"))?;
        assert_eq!(read_file(dir, "file")?["content"], "visible");
        for path in [
            ".git/config",
            "../file",
            "/etc/passwd",
            "alias/config",
            "large",
            "",
        ] {
            assert!(read_file(dir, path).is_err(), "{path}");
        }
        Ok(())
    }
}
