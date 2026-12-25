//! Runs a workflow's checks in the build sandbox.

use scarlett_workflow::{Check, Report, StepError};
use serde_json::json;

use crate::turn::controller_turn::AsyncToolRunner as _;
use crate::turn::sandbox_tool_runner::{RUN_CARGO_CHECK, RUN_CARGO_TEST, SandboxToolRunner};

/// A test run passes only if it succeeded and ran at least one test, so a
/// wrong filter or an empty package is not a pass.
pub async fn run(runner: &mut SandboxToolRunner, check: &Check) -> Result<Report, StepError> {
    let (tool, args) = match check {
        Check::CargoTest { package, filter } => (
            RUN_CARGO_TEST,
            json!({ "package": package, "filter": filter }),
        ),
        Check::CargoCheck { package } => (RUN_CARGO_CHECK, json!({ "package": package })),
    };
    let result = runner
        .run(tool, &args)
        .await
        .map_err(|error| StepError::retry(error.to_string()))?;
    let text = |key: &str| result[key].as_str().unwrap_or_default();
    if result["isError"] == true {
        return Ok(Report {
            passed: false,
            output: text("content").to_owned(),
        });
    }
    let (stdout, stderr) = (text("stdout"), text("stderr"));
    let ran = tool == RUN_CARGO_CHECK || ran_a_test(stdout);
    let note = if ran { "" } else { "\nNo test passed." };
    Ok(Report {
        passed: ran && text("status") == "succeeded",
        output: format!("{}\n{stderr}\n{stdout}{note}", text("status")),
    })
}

fn ran_a_test(stdout: &str) -> bool {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("test result: ok. "))
        .any(|line| !line.starts_with("0 passed"))
}
