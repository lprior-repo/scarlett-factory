use std::path::Path;
use std::process::Command;

use crate::error::{RequirementError, Result};

const CLAUSES: &str = "binary(=contracts) | binary(/^gate4_/) | test(/(^|::)spec_[0-9]+_/)";
const REMAINING: &str = "!(binary(=contracts) | binary(/^gate4_/) | test(/(^|::)spec_[0-9]+_/))";

pub fn run(repo: &Path, stage: &str) -> Result<bool> {
    let mut command = Command::new("cargo");
    command.current_dir(repo);
    match stage {
        "clauses" | "remaining" => {
            let filter = if stage == "clauses" { CLAUSES } else { REMAINING };
            command.args(["nextest", "run", "--locked", "--workspace", "-E", filter]);
        }
        "properties" => {
            command.args(["nextest", "run", "--locked", "--workspace"]);
            command.env("PROPTEST_CASES", "1000");
        }
        "docs" => { command.args(["test", "--locked", "--doc", "-p", "scarlett-core", "-p", "scarlett-runtime", "-p", "scarlett-server"]); }
        _ => return Err(RequirementError::Usage("unknown test stage".into())),
    }
    command.status().map(|status| status.success()).map_err(|error| RequirementError::Command(format!("run {stage} test stage: {error}")))
}
