/// Accept only an unfiltered Cargo run where every test summary is green.
/// Any ignored test, filtered test, or non-green summary anywhere in the
/// output rejects the whole run, even when other harnesses are clean.
/// The caller must independently check exit status and bind the tested tree.
pub fn passed_tests(stdout: &str) -> Option<u64> {
    let mut count = 0u64;
    for line in stdout.lines().map(str::trim_start) {
        if line.starts_with("test ") && line.ends_with(" ... ignored")
            || line.contains(" ... ignored,")
        {
            return None;
        }
        let Some(summary) = line.strip_prefix("test result: ") else {
            continue;
        };
        let mut fields = summary.strip_prefix("ok. ")?.split("; ");
        let passed = fields.next()?.strip_suffix(" passed")?;
        let mut failed = None;
        let mut ignored = None;
        let mut filtered = None;
        for field in fields {
            if let Some(n) = field.strip_suffix(" failed") {
                failed = Some(n);
            } else if let Some(n) = field.strip_suffix(" ignored") {
                ignored = Some(n);
            } else if let Some(n) = field.strip_suffix(" filtered out") {
                filtered = Some(n);
            }
        }
        if failed != Some("0") || ignored != Some("0") || filtered != Some("0") {
            return None;
        }
        count = count.checked_add(passed.parse::<u64>().ok()?)?;
    }
    (count > 0).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::passed_tests;

    const CLEAN: &str = "running 2 tests\ntest a ... ok\ntest b ... ok\n\n\
        test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";

    #[test]
    fn clean_harnesses_sum_passed_counts() {
        let stdout = format!("{CLEAN}{CLEAN}");
        assert_eq!(passed_tests(&stdout), Some(4));
    }

    #[test]
    fn clean_harness_mixed_with_ignored_harness_is_rejected() {
        let ignored = "running 2 tests\ntest c ... ok\ntest d ... ignored\n\n\
            test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        assert_eq!(passed_tests(&format!("{CLEAN}{ignored}")), None);
        assert_eq!(passed_tests(&format!("{ignored}{CLEAN}")), None);
    }

    #[test]
    fn clean_harness_mixed_with_filtered_harness_is_rejected() {
        for n in [1, 3, 10] {
            let filtered = format!(
                "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; {n} filtered out; finished in 0.00s\n"
            );
            assert_eq!(passed_tests(&format!("{CLEAN}{filtered}")), None, "{n}");
        }
    }

    #[test]
    fn ignored_test_line_without_clean_looking_summary_is_rejected() {
        let stdout = format!("test slow ... ignored\n{CLEAN}");
        assert_eq!(passed_tests(&stdout), None);
        let stdout = format!("test slow ... ignored, needs network\n{CLEAN}");
        assert_eq!(passed_tests(&stdout), None);
    }

    #[test]
    fn indented_ignored_summary_cannot_hide_behind_clean_one() {
        let hidden =
            "  test result: ok. 1 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out;\n";
        assert_eq!(passed_tests(&format!("{CLEAN}{hidden}")), None);
    }

    #[test]
    fn failed_or_missing_fields_and_empty_runs_are_rejected() {
        assert_eq!(
            passed_tests(
                "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out;\n"
            ),
            None
        );
        assert_eq!(
            passed_tests("test result: ok. 1 passed; 0 ignored; 0 filtered out;\n"),
            None
        );
        assert_eq!(
            passed_tests(
                "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n"
            ),
            None
        );
        assert_eq!(passed_tests(""), None);
    }
}
