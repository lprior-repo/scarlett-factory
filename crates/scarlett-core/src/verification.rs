/// Accept only an unfiltered Cargo run where every test summary is green.
/// Any ignored test, filtered test, non-green summary, or malformed or
/// conflicting summary field anywhere in the output rejects the whole run,
/// even when other harnesses are clean. Valid multiple suites and doc-test
/// harnesses still sum. The caller must independently check exit status and
/// bind the tested tree.
pub fn passed_tests(stdout: &str) -> Option<u64> {
    test_evidence(stdout).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestEvidenceError {
    Filtered,
    Empty,
    Ignored,
    Invalid,
}

pub fn test_evidence(stdout: &str) -> Result<u64, TestEvidenceError> {
    use TestEvidenceError::{Empty, Filtered, Ignored, Invalid};
    let mut count = 0u64;
    for line in stdout.lines().map(str::trim) {
        if line.starts_with("test ") && line.ends_with(" ... ignored")
            || line.contains(" ... ignored,")
        {
            return Err(Ignored);
        }
        let Some(summary) = line.strip_prefix("test result: ") else {
            continue;
        };
        let rest = summary.strip_prefix("ok. ").ok_or(Invalid)?;
        let rest = rest.strip_suffix(';').unwrap_or(rest);
        let mut passed = None;
        let mut failed = None;
        let mut ignored = None;
        let mut measured = None;
        let mut filtered = None;
        for field in rest.split("; ") {
            if field.starts_with("finished in ") {
                continue;
            }
            let (slot, raw) = if let Some(value) = field.strip_suffix(" passed") {
                (&mut passed, value)
            } else if let Some(value) = field.strip_suffix(" failed") {
                (&mut failed, value)
            } else if let Some(value) = field.strip_suffix(" ignored") {
                (&mut ignored, value)
            } else if let Some(value) = field.strip_suffix(" measured") {
                (&mut measured, value)
            } else if let Some(value) = field.strip_suffix(" filtered out") {
                (&mut filtered, value)
            } else {
                return Err(Invalid);
            };
            let value = raw.parse::<u64>().map_err(|_| Invalid)?;
            if slot.is_some() {
                return Err(Invalid);
            }
            *slot = Some(value);
        }
        match (passed, failed, ignored, filtered) {
            (Some(passed), Some(0), Some(0), Some(0)) => {
                count = count.checked_add(passed).ok_or(Invalid)?;
            }
            (Some(_), Some(0), Some(0), Some(_)) => return Err(Filtered),
            (Some(_), Some(0), Some(_), Some(_)) => return Err(Ignored),
            _ => return Err(Invalid),
        }
    }
    (count > 0).then_some(count).ok_or(Empty)
}

/// Accepts output only when it is a plain sequence of complete libtest runs:
/// each announces its size, lists exactly that many distinct passing tests and
/// ends with a matching summary. Result lines anywhere else reject the run.
///
/// Tests share the harness's stdout, so this stops result lines that were added
/// or doctored. It cannot expose a process that replaces the whole output.
pub fn complete_harness_runs(stdout: &str) -> Option<u64> {
    let total = passed_tests(stdout)?;
    let mut listed = 0u64;
    let mut open: Option<(u64, std::collections::BTreeSet<&str>)> = None;
    for line in stdout.lines().map(str::trim) {
        if let Some(size) = line
            .strip_prefix("running ")
            .and_then(|rest| {
                rest.strip_suffix(" tests")
                    .or_else(|| rest.strip_suffix(" test"))
            })
            .and_then(|size| size.parse().ok())
        {
            if open.is_some() {
                return None;
            }
            open = Some((size, std::collections::BTreeSet::new()));
        } else if let Some(summary) = line.strip_prefix("test result: ") {
            let (size, names) = open.take()?;
            let passed = summary
                .strip_prefix("ok. ")?
                .split_once(" passed;")?
                .0
                .parse::<u64>()
                .ok()?;
            if passed != size || u64::try_from(names.len()).ok()? != size {
                return None;
            }
            listed = listed.checked_add(size)?;
        } else if let Some((name, _)) = line
            .strip_prefix("test ")
            .and_then(|rest| rest.split_once(" ... "))
        {
            let (_, names) = open.as_mut()?;
            if !line.ends_with(" ... ok") || !names.insert(name) {
                return None;
            }
        }
    }
    (open.is_none() && listed == total).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::{complete_harness_runs, passed_tests};

    const CLEAN: &str = "running 2 tests\ntest a ... ok\ntest b ... ok\n\n\
        test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";

    #[test]
    fn complete_runs_are_counted_and_other_output_is_ignored() {
        let empty = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let panics = "\nrunning 1 test\nhello from a child process\ntest slow has been running for over 60 seconds\ntest slow - should panic ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\nall doctests ran in 0.37s; merged doctests compilation took 0.37s\n";
        assert_eq!(
            complete_harness_runs(&format!("{empty}{CLEAN}{panics}{CLEAN}")),
            Some(5)
        );
    }

    #[test]
    fn added_or_inconsistent_result_lines_are_rejected() {
        let summary = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let nested = format!("running 1 test\ntest forged ... ok\n\n{summary}");
        for forged in [
            // A line added inside a run, before one, and after one.
            CLEAN.replace("test b ... ok\n", "test b ... ok\ntest forged ... ok\n"),
            format!("test forged ... ok\n{CLEAN}"),
            format!("{CLEAN}test forged ... ok\n"),
            // A repeated name in place of a real one.
            CLEAN.replace("test b ", "test a "),
            // A complete run printed by a test, inside the real one.
            CLEAN.replace("test b ... ok\n", &format!("{nested}test b ... ok\n")),
            // A summary alone, a run without its summary, a missing line.
            format!("{CLEAN}{summary}"),
            format!("{CLEAN}running 1 test\ntest forged ... ok\n"),
            CLEAN.replace("test b ... ok\n", ""),
            // A failure hidden behind a green summary.
            CLEAN.replace("test b ... ok", "test b ... FAILED"),
        ] {
            assert_eq!(complete_harness_runs(&forged), None, "{forged}");
        }
    }

    #[test]
    fn clean_harnesses_sum_passed_counts() {
        let stdout = format!("{CLEAN}{CLEAN}");
        assert_eq!(passed_tests(&stdout), Some(4));
    }

    #[test]
    fn whitespace_around_summary_lines_is_ignored() {
        let padded = CLEAN
            .lines()
            .map(|line| format!("  {line}  "))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(passed_tests(&padded), Some(2));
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

    #[test]
    fn conflicting_summary_fields_are_rejected() {
        let cases = [
            // A failed count smuggled before a clean-looking one.
            "test result: ok. 1 passed; 1 failed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            // Duplicated fields, even when every copy is zero or matches.
            "test result: ok. 1 passed; 0 failed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 1 ignored; 0 measured; 0 filtered out;\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; 2 filtered out;\n",
            "test result: ok. 1 passed; 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; 0 passed;\n",
        ];
        for case in cases {
            assert_eq!(passed_tests(&format!("{CLEAN}{case}")), None, "{case}");
            assert_eq!(passed_tests(&format!("{case}{CLEAN}")), None, "{case}");
        }
    }

    #[test]
    fn partial_summaries_missing_each_required_count_are_rejected() {
        let cases = [
            // Missing passed count.
            "test result: ok. 0 failed; 0 ignored; 0 filtered out;\n",
            // Missing failed count.
            "test result: ok. 1 passed; 0 ignored; 0 filtered out;\n",
            // Missing ignored count.
            "test result: ok. 1 passed; 0 failed; 0 filtered out;\n",
            // Missing filtered count.
            "test result: ok. 1 passed; 0 failed; 0 ignored;\n",
        ];
        for case in cases {
            assert_eq!(passed_tests(&format!("{CLEAN}{case}")), None, "{case}");
            assert_eq!(passed_tests(&format!("{case}{CLEAN}")), None, "{case}");
        }
    }

    #[test]
    fn non_numeric_counts_are_rejected() {
        let cases = [
            "test result: ok. many passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            "test result: ok. 1 passed; -1 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in\n",
        ];
        for case in cases {
            assert_eq!(passed_tests(case), None, "{case}");
        }
    }

    #[test]
    fn count_overflow_is_rejected() {
        let max = "test result: ok. 18446744073709551615 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n";
        let one = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n";
        assert_eq!(passed_tests(&format!("{max}{one}")), None);
        assert_eq!(passed_tests(&format!("{one}{max}")), None);
        // A single count beyond u64 cannot even be parsed.
        assert_eq!(
            passed_tests(
                "test result: ok. 99999999999999999999 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n"
            ),
            None
        );
    }

    #[test]
    fn u64_max_single_suite_is_accepted() {
        let stdout = "test result: ok. 18446744073709551615 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n";
        assert_eq!(passed_tests(stdout), Some(u64::MAX));
    }

    #[test]
    fn crlf_and_trailing_whitespace_cannot_hide_ignored_tests() {
        let crlf = "test c ... ok\r\ntest d ... ignored\r\n";
        assert_eq!(passed_tests(&format!("{CLEAN}{crlf}")), None);
        let padded = "test d ... ignored \n";
        assert_eq!(passed_tests(&format!("{CLEAN}{padded}")), None);
    }

    #[test]
    fn doc_test_harnesses_are_summed_with_unit_suites() {
        let doc_tests = "running 2 tests\ntest src/lib.rs - add (line 3) ... ok\n\
            test src/lib.rs - sub (line 10) ... ok\n\n\
            test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        assert_eq!(passed_tests(doc_tests), Some(2));
        assert_eq!(passed_tests(&format!("{CLEAN}{doc_tests}")), Some(4));
        // An ignored doc-test rejects the run like any other.
        let ignored_doc = "test src/lib.rs - rare (line 42) ... ignored\n\n\
            test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        assert_eq!(
            passed_tests(&format!("{CLEAN}{doc_tests}{ignored_doc}")),
            None
        );
    }

    #[test]
    fn legacy_summary_without_measured_field_is_still_accepted() {
        let stdout = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 filtered out;\n";
        assert_eq!(passed_tests(stdout), Some(3));
    }

    #[test]
    fn truncated_or_unknown_trailing_fields_are_rejected() {
        let cases = [
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in \n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; bogus\n",
            "test result: ok.\n",
        ];
        for case in cases {
            assert_eq!(passed_tests(&format!("{CLEAN}{case}")), None, "{case}");
        }
    }
}
