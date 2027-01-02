use std::collections::BTreeSet;
use std::fs;

use crate::{normalize, registered_operations};

fn matches(called: &str, registered: &str) -> bool {
    let called: Vec<&str> = called.split('/').collect();
    let registered: Vec<&str> = registered.split('/').collect();
    called.len() == registered.len()
        && called
            .iter()
            .zip(&registered)
            .all(|(have, want)| *want == "*" || have == want)
}

fn recorded_calls() -> anyhow::Result<BTreeSet<(String, String)>> {
    let file = std::env::var_os("SCARLETT_E2E_CALLS_FILE").ok_or_else(|| {
        anyhow::anyhow!("SCARLETT_E2E_CALLS_FILE must name the file the e2e run recorded its confirmed assertions in")
    })?;
    let text = fs::read_to_string(&file)
        .map_err(|error| anyhow::anyhow!("calls file {file:?} unreadable: {error}"))?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(verb, path)| (verb.to_owned(), normalize(path)))
        .collect())
}

#[test]
#[ignore = "run last, after the whole e2e suite, with SCARLETT_E2E_CALLS_FILE naming the file that run recorded"]
fn every_registered_operation_was_successfully_asserted_during_the_e2e_run() -> anyhow::Result<()> {
    let registered = registered_operations();
    let called = recorded_calls()?;
    anyhow::ensure!(called.len() > 100, "recorded calls: {}", called.len());
    let uncovered: Vec<&String> = registered
        .iter()
        .filter(|((verb, path), _)| {
            !called
                .iter()
                .any(|(called_verb, called_path)| called_verb == verb && matches(called_path, path))
        })
        .map(|(_, label)| label)
        .collect();
    anyhow::ensure!(
        uncovered.is_empty(),
        "{} of {} registered operations were never successfully asserted by an e2e test:\n{}",
        uncovered.len(),
        registered.len(),
        uncovered
            .iter()
            .map(|label| label.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(())
}
