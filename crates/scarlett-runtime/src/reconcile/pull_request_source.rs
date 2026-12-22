use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

const SOURCE_TYPE: &str = "pull-request";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExternalIdNotText;

static PULL_REQUEST_URL: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "constant pattern, exercised by unit tests"
    )]
    Regex::new(r"^https?://[^/]+/(.+)/pull/[0-9]+(?:[/?#]|$)").expect("constant pattern compiles")
});

fn source_external_id<'a>(external_id: &'a str, workspace_id: Option<&str>) -> &'a str {
    let Some(rest) = external_id
        .strip_prefix(SOURCE_TYPE)
        .and_then(|rest| rest.strip_prefix(':'))
    else {
        return external_id;
    };
    match workspace_id.filter(|workspace| !workspace.is_empty()) {
        None => rest,
        Some(workspace) => rest
            .strip_prefix(workspace)
            .and_then(|rest| rest.strip_prefix(':'))
            .unwrap_or(external_id),
    }
}

fn metadata_names_repository(source: &Value, repository_id: i64) -> bool {
    source
        .get("metadata")
        .and_then(|metadata| metadata.get("githubRepositoryId"))
        .and_then(Value::as_f64)
        == Some(repository_id as f64)
}

pub fn is_repository_pull_request(
    source: &Value,
    repository_id: i64,
    repository_full_name: &str,
    pull_request_number: u64,
) -> Result<bool, ExternalIdNotText> {
    if source.get("integrationId").and_then(Value::as_str) != Some("github")
        || source.get("sourceType").and_then(Value::as_str) != Some(SOURCE_TYPE)
    {
        return Ok(false);
    }
    let external_id = source
        .get("externalId")
        .and_then(Value::as_str)
        .ok_or(ExternalIdNotText)?;
    let workspace_id = source.get("workspaceId").and_then(Value::as_str);
    let key = source_external_id(external_id, workspace_id);
    let number = pull_request_number.to_string();
    let by_number = key.strip_prefix("github-pr:") == Some(number.as_str());
    let by_repository = key == format!("github:{repository_id}:pull-request:{number}");
    if !by_number && !by_repository {
        return Ok(false);
    }
    let url = source
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty());
    match url.and_then(|url| PULL_REQUEST_URL.captures(url)) {
        Some(captures) => Ok(captures
            .get(1)
            .is_some_and(|path| path.as_str() == repository_full_name)),
        None => Ok(metadata_names_repository(source, repository_id)),
    }
}
