//! Parity with `session/environment-state-processor.js`: the recorded state's snapshot
//! text, attributes, and cache key, against the original's output for the same calls.

mod common;

use common::{TestResult, array, fixture, str_of};
use mastra_workspace::state::{
    EnvironmentState, RepositoryPatch, RepositoryState, SessionEnvironments, SetupStatus,
    compute_signal, environment_cache_key,
};
use serde_json::Value;

const SESSION: &str = "sess-state";

/// One snapshot as `compute_signal` reports it: key, text, workdir, repository count.
type Signal = (String, String, String, usize);

fn repo(
    slug: &str,
    dir: &str,
    branch: Option<&str>,
    default_branch: &str,
    status: SetupStatus,
) -> RepositoryState {
    RepositoryState {
        slug: slug.into(),
        dir: dir.into(),
        branch: branch.map(str::to_owned),
        default_branch: default_branch.into(),
        setup_status: status,
        change_request_url: None,
    }
}

fn state(working_directory: &str, repositories: Vec<RepositoryState>) -> EnvironmentState {
    EnvironmentState {
        working_directory: working_directory.into(),
        repositories,
        note: None,
    }
}

fn signal(registry: &SessionEnvironments, untrusted: bool) -> Option<Signal> {
    compute_signal(registry, SESSION, untrusted, None).map(|s| {
        (
            s.cache_key,
            s.contents,
            s.working_directory,
            s.repository_count,
        )
    })
}

/// Compare one snapshot against the original's `cases[]` entry for `label`.
fn assert_case(cases: &[Value], label: &str, actual: Option<Signal>) -> TestResult {
    let expected = cases
        .iter()
        .find(|c| c["label"] == label)
        .ok_or_else(|| format!("no fixture case {label}"))?;
    let Some((cache_key, contents, working_directory, count)) = actual else {
        assert!(
            expected["cacheKey"].is_null(),
            "{label}: expected no signal"
        );
        return Ok(());
    };
    assert_eq!(cache_key, str_of(expected, "cacheKey")?, "{label} key");
    assert_eq!(contents, str_of(expected, "contents")?, "{label} contents");
    assert_eq!(
        working_directory,
        str_of(&expected["attributes"], "workingDirectory")?,
        "{label} dir"
    );
    assert_eq!(
        i64::try_from(count)?,
        expected["attributes"]["repositories"]
            .as_i64()
            .ok_or("missing repositories count")?,
        "{label} count"
    );
    Ok(())
}

#[test]
fn snapshot_cases_match_original() -> TestResult {
    let oracle = fixture("state.json")?;
    let cases = array(&oracle["cases"])?;
    let mut registry = SessionEnvironments::new();

    assert_case(
        cases,
        "untracked-session-emits-nothing",
        signal(&registry, false),
    )?;

    let single = state(
        "/srv/root/sess",
        vec![repo(
            "acme/web",
            "/srv/root/sess/web",
            Some("feat/x"),
            "main",
            SetupStatus::Ok,
        )],
    );
    registry.record(SESSION, single, Vec::new());
    assert_case(cases, "single-repo", signal(&registry, false))?;
    assert_case(cases, "single-repo-untrusted", signal(&registry, true))?;

    let multi = state(
        "/srv/a&b<c>",
        vec![
            repo(
                "acme/<web>",
                "/srv/a&b<c>/web",
                None,
                "main",
                SetupStatus::Skipped,
            ),
            RepositoryState {
                change_request_url: Some(Some("https://h/x?a=1&b=2".into())),
                ..repo(
                    "acme/api",
                    "/srv/a&b<c>/api",
                    Some("dev"),
                    "trunk",
                    SetupStatus::Failed,
                )
            },
        ],
    );
    registry.record(SESSION, multi, Vec::new());
    registry.set_note(SESSION, Some("note <b>&</b>"));
    assert_case(
        cases,
        "multi-repo-escaped-with-note-and-cr",
        signal(&registry, false),
    )?;

    registry.update_repository(
        SESSION,
        "ACME/API",
        &RepositoryPatch {
            branch: Some(Some("feat/y".into())),
            change_request_url: Some(Some("https://h/pr/9".into())),
        },
    );
    registry.update_repository(
        SESSION,
        "acme/none",
        &RepositoryPatch {
            branch: Some(Some("ignored".into())),
            change_request_url: None,
        },
    );
    registry.set_note(SESSION, None);
    assert_case(
        cases,
        "patch-repo-then-clear-note",
        signal(&registry, false),
    )
}

#[test]
fn cache_keys_match_original_json_bytes() -> TestResult {
    let oracle = fixture("state.json")?;
    let keys = array(&oracle["keys"])?;
    let samples = [
        state("/w", Vec::new()),
        EnvironmentState {
            note: Some("n".into()),
            ..state(
                "/w",
                vec![repo("a/b", "/w/b", None, "main", SetupStatus::Ok)],
            )
        },
        state(
            "/w\u{2028}\"q\\\u{1}",
            vec![RepositoryState {
                change_request_url: Some(Some("u".into())),
                ..repo("é😀", "/w/é", Some("x"), "m", SetupStatus::Ok)
            }],
        ),
    ];
    if samples.len() != keys.len() {
        return Err("sample count drifted from the oracle".into());
    }
    for (sample, expected) in samples.iter().zip(keys) {
        assert_eq!(
            environment_cache_key(sample, false),
            str_of(expected, "cacheKey")?,
            "sample {}",
            expected["state"]
        );
    }
    Ok(())
}
