use std::path::Path;
use std::process::Command;

use crate::error::{RequirementError, Result};

const CLAUSES: &str = "binary(=contracts) | binary(/^gate4_/) | test(/(^|::)spec_[0-9]+_/)";
const REMAINING: &str = "!(binary(=contracts) | binary(/^gate4_/) | test(/(^|::)spec_[0-9]+_/))";
const PROPERTIES: &str = "binary(=props) | binary(=gate4_property_growth) | binary(=gate4_expr_bytecodeoracle) | test(/(^|::)(model_tests|sim_tests|stream_fault_tests)::/) | test(/(^|::)(a_failure_after_tools_ran_keeps_every_completed_round|spec_304_start_and_end_keys_never_collide|spec_106_any_input_gives_a_sane_report|spec_106_input_order_does_not_matter|spec_001_valid_ids_round_trip|spec_001_parse_never_panics)$/)";

pub fn run(repo: &Path, stage: &str) -> Result<bool> {
    let mut command = Command::new("cargo");
    command.current_dir(repo);
    match stage {
        "clauses" | "remaining" | "properties" => {
            let filter = match stage { "clauses" => CLAUSES, "remaining" => REMAINING, _ => PROPERTIES };
            command.args(["nextest", "run", "--locked", "--workspace", "-E", filter]);
            if stage == "properties" { command.env("PROPTEST_CASES", "1000"); }
        }
        "docs" => { command.args(["test", "--locked", "--doc", "-p", "scarlett-core", "-p", "scarlett-runtime", "-p", "scarlett-server"]); }
        _ => return Err(RequirementError::Usage("unknown test stage".into())),
    }
    command.status().map(|status| status.success()).map_err(|error| RequirementError::Command(format!("run {stage} test stage: {error}")))
}
