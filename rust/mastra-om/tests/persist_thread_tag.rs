//! Replays the observe-side thread tagging of `ObservationStrategy` against
//! `fixtures/persist-thread-tag-dist-vectors.json`. Each `output` is produced by the dist's own
//! methods (see `dump-persist-thread-tag-vectors.mjs`), never typed by hand.

use mastra_memory::om::observation_groups::{ObservationGroup, wrap_observation_group};
use mastra_om::observe::thread_tag::{
    ObservationScope, create_observation_group, obscure_thread_id, strip_thread_tags,
    wrap_observations, wrap_with_thread_tag,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn vectors() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!(
        "fixtures/persist-thread-tag-dist-vectors.json"
    ))
}

fn str_field<'a>(case: &'a Value, key: &str) -> Result<&'a str, String> {
    case.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("case missing string field {key}"))
}

fn scope_of(name: &str) -> Result<ObservationScope, String> {
    match name {
        "resource" => Ok(ObservationScope::Resource),
        "thread" => Ok(ObservationScope::Thread),
        other => Err(format!("unknown scope {other}")),
    }
}

fn group_of(case: &Value) -> Result<Option<ObservationGroup>, String> {
    match case.get("group") {
        None | Some(Value::Null) => Ok(None),
        Some(group) => Ok(Some(ObservationGroup {
            id: str_field(group, "id")?.to_owned(),
            range: str_field(group, "range")?.to_owned(),
            kind: None,
            content: str_field(group, "content")?.to_owned(),
        })),
    }
}

#[test]
fn obscure_thread_id_matches_dist_xxhash() -> TestResult {
    let v = vectors()?;
    let cases = v["obscureIds"].as_array().ok_or("obscureIds")?;
    assert_eq!(cases.len(), 5);
    for case in cases {
        let id = str_field(case, "threadId")?;
        assert_eq!(
            obscure_thread_id(id),
            str_field(case, "obscured")?,
            "thread {id:?}"
        );
    }
    Ok(())
}

#[test]
fn strip_thread_tags_matches_dist() -> TestResult {
    let v = vectors()?;
    for case in v["stripThreadTags"].as_array().ok_or("stripThreadTags")? {
        let input = str_field(case, "input")?;
        assert_eq!(
            strip_thread_tags(input),
            str_field(case, "output")?,
            "input {input:?}"
        );
    }
    Ok(())
}

#[test]
fn wrap_observation_group_matches_dist() -> TestResult {
    let v = vectors()?;
    for case in v["wrapInObservationGroup"]
        .as_array()
        .ok_or("wrapInObservationGroup")?
    {
        let kind = case.get("kind").and_then(Value::as_str);
        let actual = wrap_observation_group(
            str_field(case, "observations")?,
            str_field(case, "range")?,
            str_field(case, "id")?,
            kind,
        );
        assert_eq!(actual, str_field(case, "output")?, "case {kind:?}");
    }
    Ok(())
}

#[test]
fn wrap_with_thread_tag_matches_dist() -> TestResult {
    let v = vectors()?;
    let cases = v["wrapWithThreadTag"]
        .as_array()
        .ok_or("wrapWithThreadTag")?;
    assert_eq!(cases.len(), 16);
    for case in cases {
        let group = group_of(case)?;
        let actual = wrap_with_thread_tag(
            str_field(case, "threadId")?,
            str_field(case, "observations")?,
            group.as_ref(),
            case["obscureThreadIds"]
                .as_bool()
                .ok_or("obscureThreadIds")?,
        );
        assert_eq!(actual, str_field(case, "output")?, "case {case}");
    }
    Ok(())
}

#[test]
fn create_observation_group_matches_dist() -> TestResult {
    let v = vectors()?;
    for case in v["createObservationGroup"]
        .as_array()
        .ok_or("createObservationGroup")?
    {
        let actual = create_observation_group(
            case["retrieval"].as_bool().ok_or("retrieval")?,
            scope_of(str_field(case, "scope")?)?,
            str_field(case, "observations")?,
            str_field(case, "range")?,
            "anchor0000000000",
        );
        let expected = match case.get("group") {
            None | Some(Value::Null) => None,
            Some(group) => Some((str_field(group, "range")?, str_field(group, "content")?)),
        };
        match (actual, expected) {
            (None, None) => {}
            (Some(actual), Some((range, content))) => {
                assert_eq!(actual.range, range, "case {case}");
                assert_eq!(actual.content, content, "case {case}");
            }
            _ => return Err(format!("case {case}: retrieval presence differs").into()),
        }
    }
    Ok(())
}

#[test]
fn wrap_observations_matches_dist() -> TestResult {
    let v = vectors()?;
    let cases = v["wrapObservations"].as_array().ok_or("wrapObservations")?;
    assert_eq!(cases.len(), 32);
    for case in cases {
        let existing = case.get("existing").and_then(Value::as_str);
        let last = case.get("lastObservedAt").and_then(Value::as_str);
        let group = group_of(case)?;
        let actual = wrap_observations(
            "* 🙂 observed\n* b",
            existing,
            "thread-1",
            last,
            group.as_ref(),
            scope_of(str_field(case, "scope")?)?,
            false,
        );
        assert_eq!(actual, str_field(case, "output")?, "case {case}");
    }
    Ok(())
}
