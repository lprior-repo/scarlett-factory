//! Parity with `sandbox/workdir.js`, against fixtures captured from the original JS (see rust/MAP.md).

mod common;

use common::{TestResult, array, fixture, str_of};
use mastra_workspace::workdir::{
    WorkdirError, derive_local_workdir, derive_remote_repo_dir, repo_dir_under,
    repository_directory_name, resolve_contained_local_workdir, sanitize_segment,
};
use serde_json::Value;

#[test]
fn repository_directory_names_match_original() -> TestResult {
    let fixture = fixture("workdir.json")?;
    for case in array(&fixture["repoDirCases"])? {
        let input = str_of(case, "input")?;
        assert_eq!(
            repository_directory_name(input),
            str_of(case, "expected")?,
            "input {input:?}"
        );
    }
    Ok(())
}

#[test]
fn sanitize_segment_matches_original() -> TestResult {
    let fixture = fixture("workdir.json")?;
    for case in array(&fixture["sanitizeCases"])? {
        let input = str_of(case, "input")?;
        assert_eq!(
            sanitize_segment(input),
            str_of(case, "expected")?,
            "input {input:?}"
        );
    }
    Ok(())
}

#[test]
fn repo_dir_under_matches_original() -> TestResult {
    let fixture = fixture("workdir.json")?;
    for case in array(&fixture["repoDirUnder"])? {
        let parent = str_of(case, "parent")?;
        let repo = str_of(case, "repo")?;
        assert_eq!(
            repo_dir_under(parent, repo),
            str_of(case, "expected")?,
            "{parent} {repo}"
        );
    }
    Ok(())
}

#[test]
fn contained_workdirs_match_original_paths_and_refusals() -> TestResult {
    let fixture = fixture("workdir.json")?;
    for case in array(&fixture["containedCases"])? {
        let root = str_of(case, "root")?;
        let segments = strings(&case["segments"])?;
        let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
        let actual = resolve_contained_local_workdir(root, &refs);
        if let Some(ok) = case.get("ok") {
            let resolved = actual.map_err(|err| format!("{root} {segments:?}: {err}"))?;
            assert_eq!(resolved, str_of(ok, "path")?, "{root} {segments:?}");
        } else {
            let err = actual.err().ok_or("expected refusal")?;
            assert_eq!(
                err.to_string(),
                str_of(case, "error")?,
                "{root} {segments:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn derived_workdirs_match_original_per_provider() -> TestResult {
    let fixture = fixture("workdir.json")?;
    for case in array(&fixture["deriveCases"])? {
        let sandbox = &case["sandbox"];
        let provider = str_of(sandbox, "provider")?;
        let working_directory = sandbox["workingDirectory"].as_str();
        let repo = str_of(case, "repo")?;

        check_local(
            &case["local"],
            derive_local_workdir(provider, working_directory, repo),
            repo,
        )?;

        let remote = derive_remote_repo_dir(provider, working_directory, repo);
        let ok = case["remote"].get("ok").ok_or("remote case without ok")?;
        assert_eq!(
            remote.as_deref(),
            ok["path"].as_str(),
            "remote {provider} {repo}"
        );
    }
    Ok(())
}

fn check_local(
    expected: &Value,
    actual: Result<Option<String>, WorkdirError>,
    repo: &str,
) -> TestResult {
    if let Some(ok) = expected.get("ok") {
        let path = actual.map_err(|err| format!("local {repo}: {err}"))?;
        assert_eq!(path.as_deref(), ok["path"].as_str(), "local {repo}");
    } else {
        let err = actual.err().ok_or("expected refusal")?;
        assert_eq!(err.to_string(), str_of(expected, "error")?, "local {repo}");
    }
    Ok(())
}

fn strings(value: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    array(value)?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "expected a string".into())
        })
        .collect()
}
