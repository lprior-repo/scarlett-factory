use super::{Lab, PLAIN_RUNNER, PROTECTED_TEST, TestResult, assert_policy_refusal, fixed, judge};
use std::fs;

#[test]
fn a_candidate_cannot_replace_or_remove_a_locked_acceptance_test() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        fs::write(seed.join("tests/acceptance.rs"), PROTECTED_TEST)?;
        Ok(())
    })?;
    lab.write_policy(Some(&["**"]))?;
    for remove in [false, true] {
        let answer = judge(&lab, |checkout| {
            fs::write(checkout.join("src/lib.rs"), fixed())?;
            let acceptance = checkout.join("tests/acceptance.rs");
            if remove {
                fs::remove_file(acceptance)?;
            } else {
                fs::write(acceptance, "#[test]\nfn adds_pair() {}\n")?;
            }
            Ok(())
        })?;
        assert_policy_refusal(&answer, "trusted acceptance tests");
    }
    Ok(())
}

#[test]
fn a_candidate_cannot_change_locked_contract_types_or_invariants() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        fs::create_dir_all(seed.join(".scarlett/contracts"))?;
        fs::write(seed.join(".scarlett/contracts/types.rs"), "pub struct Account;\n")?;
        fs::write(seed.join(".scarlett/contracts/invariants.md"), "Balance is nonnegative.\n")?;
        Ok(())
    })?;
    lab.write_policy(Some(&["**"]))?;
    for path in [".scarlett/contracts/types.rs", ".scarlett/contracts/invariants.md"] {
        let answer = judge(&lab, |checkout| {
            fs::write(checkout.join("src/lib.rs"), fixed())?;
            fs::write(checkout.join(path), "changed\n")?;
            Ok(())
        })?;
        assert_policy_refusal(&answer, "trusted acceptance contracts");
    }
    Ok(())
}
