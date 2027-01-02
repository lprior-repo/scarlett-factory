use crate::error::{RequirementError, Result, io_error};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const HEADER: &str = "scarlett-requirements-run";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Ignored,
    Passed,
    Failed,
}

impl Outcome {
    fn event(self) -> &'static str {
        match self {
            Outcome::Ignored => "ignored",
            Outcome::Passed => "ok",
            Outcome::Failed => "failed",
        }
    }

    fn parse(event: &str) -> Option<Outcome> {
        [Outcome::Ignored, Outcome::Passed, Outcome::Failed]
            .into_iter()
            .find(|outcome| outcome.event() == event)
    }
}

#[derive(Debug, Default)]
pub struct RunResults {
    outcomes: BTreeMap<String, Outcome>,
    commits: Vec<(PathBuf, String)>,
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn test_event(value: &Value) -> Option<(String, Outcome)> {
    if text(value, "type") != Some("test") {
        return None;
    }
    let outcome = text(value, "event").and_then(Outcome::parse)?;
    text(value, "name").map(|name| (name.to_string(), outcome))
}

pub fn events_from_nextest(stdout: &str) -> std::result::Result<Vec<(String, Outcome)>, String> {
    let mut events = Vec::new();
    for line in stdout.lines().filter(|line| line.starts_with("{\"type\":")) {
        let value: Value = serde_json::from_str(line)
            .map_err(|error| format!("unreadable nextest event: {error}"))?;
        events.extend(test_event(&value));
    }
    if events.is_empty() {
        return Err(
            "no finished tests; run cargo nextest run --message-format libtest-json-plus"
                .to_string(),
        );
    }
    Ok(events)
}

pub fn render(commit: &str, events: &[(String, Outcome)]) -> String {
    let mut out = format!("{}\n", json!({"type": HEADER, "commit": commit}));
    for (name, outcome) in events {
        out.push_str(&format!(
            "{}\n",
            json!({"type": "test", "event": outcome.event(), "name": name})
        ));
    }
    out
}

impl RunResults {
    pub fn load(paths: &[PathBuf]) -> Result<RunResults> {
        let mut results = RunResults::default();
        for path in paths {
            let text = std::fs::read_to_string(path).map_err(|error| io_error(path, error))?;
            results.add(path, &text)?;
        }
        Ok(results)
    }

    pub fn add(&mut self, path: &Path, contents: &str) -> Result<()> {
        let fail = |reason: String| RequirementError::Results {
            path: path.to_path_buf(),
            reason,
        };
        let read = |line: &str| {
            serde_json::from_str::<Value>(line).map_err(|error| fail(error.to_string()))
        };
        let mut lines = contents.lines();
        let header = read(lines.next().ok_or_else(|| fail("empty file".to_string()))?)?;
        let commit = text(&header, "commit").filter(|_| text(&header, "type") == Some(HEADER));
        let commit = commit.ok_or_else(|| {
            fail("first line is not a run header; use scarlett-requirements record".to_string())
        })?;
        let mut count = 0_usize;
        for line in lines {
            let (name, outcome) = test_event(&read(line)?)
                .ok_or_else(|| fail(format!("not a finished test: {line}")))?;
            let kept = self.outcomes.entry(name).or_insert(outcome);
            *kept = outcome.max(*kept);
            count += 1;
        }
        if count == 0 {
            return Err(fail("no finished tests".to_string()));
        }
        self.commits.push((path.to_path_buf(), commit.to_string()));
        Ok(())
    }

    pub fn outcome(&self, test: &str) -> Option<Outcome> {
        self.outcomes.get(test).copied()
    }

    pub fn commits(&self) -> &[(PathBuf, String)] {
        &self.commits
    }
}

#[cfg(test)]
mod tests {
    use super::{Outcome, RunResults, events_from_nextest, render};
    use std::path::Path;

    fn load(files: &[&str]) -> Option<RunResults> {
        let mut results = RunResults::default();
        for file in files {
            results.add(Path::new("r"), file).ok()?;
        }
        Some(results)
    }

    #[test]
    fn passed_ids_are_prefixed_with_binary_and_skip_failures() {
        let stdout = "pg started\n{\"type\":\"suite\",\"event\":\"started\",\"test_count\":3}\n{\"type\":\"test\",\"event\":\"started\",\"name\":\"scarlett-flow::scarlett_flow$m::tests::a\"}\n{\"type\":\"test\",\"event\":\"ok\",\"name\":\"scarlett-flow::scarlett_flow$m::tests::a\",\"exec_time\":0.1}\n{\"type\":\"test\",\"event\":\"failed\",\"name\":\"scarlett-flow::scarlett_flow$m::tests::b\",\"stdout\":\"private\"}\n{\"type\":\"test\",\"event\":\"ignored\",\"name\":\"scarlett-flow::scarlett_flow$m::tests::c\"}\n{\"type\":\"test\",\"event\":\"ok\",\"name\":\"scarlett-flow::wf$d\"}\n";
        let events = events_from_nextest(stdout).unwrap_or_default();
        let file = render("abc", &events);
        assert!(!file.contains("private"));
        let results = load(&[&file]);
        let outcome = |id: &str| results.as_ref().and_then(|found| found.outcome(id));
        assert_eq!(
            outcome("scarlett-flow::scarlett_flow$m::tests::a"),
            Some(Outcome::Passed)
        );
        assert_eq!(
            outcome("scarlett-flow::scarlett_flow$m::tests::b"),
            Some(Outcome::Failed)
        );
        assert_eq!(
            outcome("scarlett-flow::scarlett_flow$m::tests::c"),
            Some(Outcome::Ignored)
        );
        assert_eq!(outcome("scarlett-flow::wf$d"), Some(Outcome::Passed));
        assert_eq!(outcome("scarlett-flow::wf$e"), None);
    }

    #[test]
    fn a_failure_in_any_run_wins_and_a_pass_beats_ignored() {
        let run = |outcome| render("abc", &[("t".to_string(), outcome)]);
        let merged = |a, b| load(&[&run(a), &run(b)]).and_then(|found| found.outcome("t"));
        assert_eq!(
            merged(Outcome::Failed, Outcome::Passed),
            Some(Outcome::Failed)
        );
        assert_eq!(
            merged(Outcome::Passed, Outcome::Failed),
            Some(Outcome::Failed)
        );
        assert_eq!(
            merged(Outcome::Ignored, Outcome::Passed),
            Some(Outcome::Passed)
        );
    }

    #[test]
    fn files_without_a_run_header_or_tests_are_rejected() {
        assert!(load(&["{\"type\":\"test\",\"event\":\"ok\",\"name\":\"t\"}\n"]).is_none());
        assert!(load(&[&render("abc", &[])]).is_none());
        assert!(events_from_nextest("test a ... ok\n").is_err());
    }
}
