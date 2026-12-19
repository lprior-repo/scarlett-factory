use std::io::Read;
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use scarlett_runtime::turn::FactoryError;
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
    verified: Option<(String, String, u64)>,
    published: bool,
    cancel: Arc<AtomicBool>,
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
            verified: None,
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
             JOIN mastra_threads t ON t.id=b.thread_id AND t.\"resourceId\"=b.resource_id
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
            tools.push(tool(APPLY,"Apply one unified diff to tracked files. Run unfiltered run_cargo_test at the root and obtain independent verification for the returned tree before publishing.",json!({"patch":{"type":"string"}})));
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
        self.verified = self.checkout.applied_tree().and_then(|tree| {
            let count = test_count(name, args, result.as_ref().ok()?)?;
            Some((tree.to_owned(), args["package"].as_str()?.to_owned(), count))
        });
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
            let tree = self
                .checkout
                .apply_patch(argument("patch")?)
                .map_err(FactoryError::new)?;
            self.verified = None;
            return Ok(
                json!({"status":"applied","tree":tree,"artifact_id":self.checkout.artifact_id(),"repository":self.checkout.remote_url(),"branch":self.checkout.publish_branch()}),
            );
        }
        let input =
            Publish::deserialize(args).map_err(|error| FactoryError::new(error.to_string()))?;
        let Some((tree, package, passed)) = &self.verified else {
            return Err(FactoryError::new(
                "Publishing requires a successful unfiltered test run with positive test evidence",
            ));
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
            .require_receipt(tree, input.branch, package, *passed)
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
        self.verified = None;
        Ok(json!({"status":"published","branch":input.branch,"commit":commit,"tree":input.tree}))
    }
}

// Tool output is an additional signal. An independent operator receipt is mandatory.
fn test_count(name: &str, args: &Value, result: &Value) -> Option<u64> {
    if name != "run_cargo_test"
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
    assert_eq!(test_count("run_cargo_test", &json!({}), &ok), Some(1));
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
