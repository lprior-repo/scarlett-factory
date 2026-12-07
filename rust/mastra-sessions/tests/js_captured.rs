//! Expected values captured by running the installed Factory JS (`node` against
//! `@mastra/factory/dist/session/session-title.js`, `session-threads.js` and the
//! factory-contract `legacyGithubWorkItemBranch`) on these exact inputs.

use mastra_sessions::memory_resource::memory_resource_of;
use mastra_sessions::session_create::legacy_github_work_item_branch;
use mastra_sessions::session_title::normalize_session_title;
use mastra_sessions::{SessionIdentity, Thread, Visibility};

#[test]
fn title_matches_js_capture() {
    let spaced = "x ".repeat(60);
    let capped_spaced = "x ".repeat(40);
    let cases: &[(&str, Option<&str>)] = &[
        ("  hello   world  ", Some("hello world")),
        ("", None),
        ("   ", None),
        ("\u{a0}x\u{2003}y\u{3000}", Some("x y")),
        (&"a".repeat(100), Some(&"a".repeat(80))),
        (&format!("{} tail", "é".repeat(85)), Some(&"é".repeat(80))),
        (&"🙂".repeat(81), Some(&"🙂".repeat(80))),
        (spaced.as_str(), Some(&capped_spaced[..79])),
        ("\u{feff}hi\u{feff}", Some("hi")),
        ("abc\t\n def", Some("abc def")),
    ];
    for (input, expected) in cases {
        assert_eq!(
            normalize_session_title(input).as_deref(),
            *expected,
            "title {input:?}"
        );
    }
}

#[test]
fn legacy_branch_matches_js_capture() {
    let cases: &[(&str, Option<&str>)] = &[
        ("factory/issue-12-abc", Some("factory/issue-12")),
        ("factory/pr-5-abcdefghijkl", Some("factory/pr-5")),
        ("factory/pr-5-abcdefghijklm", None),
        ("factory/issue-0-abc", None),
        ("factory/issue-7-ABC", None),
        ("factory/issue-7-", None),
        ("factory/pr-12-x1", Some("factory/pr-12")),
        ("factory/issue-12", None),
        ("main", None),
        ("factory/issue-12-a-b", None),
        ("factory/issue-120-z", Some("factory/issue-120")),
    ];
    for (branch, expected) in cases {
        assert_eq!(
            legacy_github_work_item_branch(branch),
            *expected,
            "branch {branch:?}"
        );
    }
}

fn session(
    visibility: Visibility,
    factory: Option<&str>,
    branch: Option<&str>,
    origin: Option<&str>,
) -> SessionIdentity {
    SessionIdentity {
        session_id: "s1".into(),
        user_id: "u1".into(),
        factory_project_id: factory.map(str::to_owned),
        branch: branch.map(str::to_owned),
        origin_session_id: origin.map(str::to_owned),
        visibility,
    }
}

fn own(resource: Option<&str>) -> Thread {
    Thread {
        id: "s1".into(),
        resource_id: resource.map(str::to_owned),
        updated_at_ms: 0,
    }
}

#[test]
fn memory_resource_matches_js_capture() {
    use Visibility::{Org, Private};
    let cases: Vec<(&str, SessionIdentity, Option<Thread>, bool, &str)> = vec![
        (
            "org factory",
            session(Org, Some("f1"), None, None),
            None,
            false,
            "f1",
        ),
        (
            "org no run binding, own on factory",
            session(Org, Some("f1"), None, None),
            Some(own(Some("f1"))),
            false,
            "f1",
        ),
        (
            "org run-bound own on factory",
            session(Org, Some("f1"), None, None),
            Some(own(Some("f1"))),
            true,
            "f1",
        ),
        (
            "private own on factory",
            session(Private, Some("f1"), None, None),
            Some(own(Some("f1"))),
            true,
            "f1",
        ),
        (
            "private own on user",
            session(Private, Some("f1"), None, None),
            Some(own(Some("u1"))),
            false,
            "u1",
        ),
        (
            "slack org",
            session(Org, Some("f1"), Some("slack/x"), None),
            Some(own(Some("s1"))),
            false,
            "s1",
        ),
        (
            "slack private",
            session(Private, Some("f1"), Some("slack/x"), None),
            Some(own(Some("f1"))),
            false,
            "u1",
        ),
        (
            "side session org",
            session(Org, Some("f1"), None, Some("o1")),
            None,
            false,
            "f1",
        ),
        (
            "no factory org",
            session(Org, None, None, None),
            Some(own(Some("f1"))),
            true,
            "u1",
        ),
    ];
    for (name, s, o, run_bound, expected) in cases {
        assert_eq!(
            memory_resource_of(&s, o.as_ref(), run_bound),
            expected,
            "{name}"
        );
    }
}
