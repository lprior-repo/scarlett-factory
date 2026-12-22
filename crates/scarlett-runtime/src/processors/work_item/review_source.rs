use serde::Serialize;
use serde_json::{Map, Value};

use super::fields::session_url;
use super::WorkItemRunBinding;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewSourceUnavailable {
    WorkItemMissing,
    ActiveBindingMissing,
    BindingInactive,
    BindingMismatch,
    MissingPublicOrigin,
    MissingSessionUrl,
    MissingReviewTarget,
    MissingSourceAuthor,
    MissingRepositoryMetadata,
    IncompleteReviewTarget,
    IncompleteRepositoryBinding,
    UnsupportedProvider,
    InvalidMetadataShape,
    SerializationFailure,
    InvalidPublicOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTarget {
    pub integration_id: String,
    #[serde(rename = "type")]
    pub source_type: String,
    pub external_id: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "provider", rename_all_fields = "camelCase")]
pub enum BoundRepository {
    #[serde(rename = "github")]
    Github { repository_id: i64 },
    #[serde(rename = "gitlab")]
    Gitlab { host: String, project_id: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSource {
    pub session_url: String,
    pub triggered_by: String,
    pub review_target: ReviewTarget,
    pub bound_repository: Option<BoundRepository>,
}

fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
}

fn review_target(item: &Value) -> Result<ReviewTarget, ReviewSourceUnavailable> {
    let source = item
        .get("externalSource")
        .and_then(Value::as_object)
        .ok_or(ReviewSourceUnavailable::MissingReviewTarget)?;
    let integration_id =
        text(source.get("integrationId")).ok_or(ReviewSourceUnavailable::IncompleteReviewTarget)?;
    let source_type =
        text(source.get("type")).ok_or(ReviewSourceUnavailable::IncompleteReviewTarget)?;
    let external_id =
        text(source.get("externalId")).ok_or(ReviewSourceUnavailable::IncompleteReviewTarget)?;
    if !matches!(integration_id, "github" | "gitlab") {
        return Err(ReviewSourceUnavailable::UnsupportedProvider);
    }
    if source_type != "pull-request" {
        return Err(ReviewSourceUnavailable::IncompleteReviewTarget);
    }
    let url = match source.get("url") {
        None | Some(Value::Null) => None,
        Some(Value::String(url)) if !url.trim().is_empty() => Some(url.clone()),
        _ => return Err(ReviewSourceUnavailable::IncompleteReviewTarget),
    };
    Ok(ReviewTarget {
        integration_id: integration_id.to_owned(),
        source_type: source_type.to_owned(),
        external_id: external_id.to_owned(),
        url,
    })
}

fn metadata(item: &Value) -> Result<Option<&Map<String, Value>>, ReviewSourceUnavailable> {
    match item.get("metadata") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(metadata)) => Ok(Some(metadata)),
        _ => Err(ReviewSourceUnavailable::InvalidMetadataShape),
    }
}

fn bound_repository(
    integration_id: &str,
    metadata: Option<&Map<String, Value>>,
) -> Result<Option<BoundRepository>, ReviewSourceUnavailable> {
    let Some(metadata) = metadata else {
        return Ok(None);
    };
    let repository_id = |key: &str| match metadata.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_u64()
            .and_then(|value| i64::try_from(value).ok())
            .map(Some)
            .ok_or(ReviewSourceUnavailable::IncompleteRepositoryBinding),
        _ => Err(ReviewSourceUnavailable::IncompleteRepositoryBinding),
    };
    match integration_id {
        "github" => repository_id("githubRepositoryId")
            .map(|id| id.map(|repository_id| BoundRepository::Github { repository_id })),
        "gitlab" => {
            let host = match metadata.get("gitlabHost") {
                None | Some(Value::Null) => None,
                Some(Value::String(host)) if !host.trim().is_empty() => Some(host.as_str()),
                _ => return Err(ReviewSourceUnavailable::IncompleteRepositoryBinding),
            };
            let project_id = repository_id("gitlabProjectId")?;
            match (host, project_id) {
                (None, None) => Ok(None),
                (Some(host), Some(project_id)) => Ok(Some(BoundRepository::Gitlab {
                    host: host.to_owned(),
                    project_id,
                })),
                _ => Err(ReviewSourceUnavailable::IncompleteRepositoryBinding),
            }
        }
        _ => Err(ReviewSourceUnavailable::UnsupportedProvider),
    }
}

pub fn review_source(
    item: Option<&Value>,
    binding: Option<&WorkItemRunBinding>,
    public_origin: Option<&str>,
) -> Result<ReviewSource, ReviewSourceUnavailable> {
    let item = item.ok_or(ReviewSourceUnavailable::WorkItemMissing)?;
    let binding = binding.ok_or(ReviewSourceUnavailable::ActiveBindingMissing)?;
    if !binding.active {
        return Err(ReviewSourceUnavailable::BindingInactive);
    }
    if item.get("id").and_then(Value::as_str) != Some(binding.work_item_id.as_str()) {
        return Err(ReviewSourceUnavailable::BindingMismatch);
    }
    let target = review_target(item)?;
    let metadata = metadata(item)?;
    let metadata = metadata.ok_or(ReviewSourceUnavailable::MissingRepositoryMetadata)?;
    let triggered_by = text(metadata.get("author"))
        .ok_or(ReviewSourceUnavailable::MissingSourceAuthor)?
        .to_owned();
    let origin = public_origin.ok_or(ReviewSourceUnavailable::MissingPublicOrigin)?;
    if [
        &binding.factory_project_id,
        &binding.session_id,
        &binding.thread_id,
    ]
    .into_iter()
    .any(|value| value.trim().is_empty())
    {
        return Err(ReviewSourceUnavailable::MissingSessionUrl);
    }
    let session_url = session_url(
        Some(origin),
        &binding.factory_project_id,
        &binding.session_id,
        &binding.thread_id,
    )
    .ok_or(ReviewSourceUnavailable::InvalidPublicOrigin)?;
    let bound_repository = bound_repository(&target.integration_id, Some(metadata))?;
    Ok(ReviewSource {
        session_url,
        triggered_by,
        review_target: target,
        bound_repository,
    })
}

#[cfg(test)]
mod tests {
    use super::{review_source, ReviewSourceUnavailable};
    use crate::processors::work_item::WorkItemRunBinding;
    use serde_json::{json, Value};

    fn binding(work_item_id: &str, active: bool) -> WorkItemRunBinding {
        WorkItemRunBinding {
            id: "binding-1".to_owned(),
            org_id: "org-1".to_owned(),
            work_item_id: work_item_id.to_owned(),
            session_id: "session id".to_owned(),
            thread_id: "thread id".to_owned(),
            factory_project_id: "project id".to_owned(),
            branch: "factory/pr-17".to_owned(),
            active,
        }
    }

    fn item(extra: Value) -> Value {
        let mut object = extra.as_object().cloned().unwrap_or_default();
        object.insert("id".to_owned(), json!("card-1"));
        Value::Object(object)
    }

    fn evaluate(
        item: Option<&Value>,
        binding: Option<&WorkItemRunBinding>,
        origin: Option<&str>,
    ) -> Result<Value, ReviewSourceUnavailable> {
        review_source(item, binding, origin).and_then(|source| {
            serde_json::to_value(source).map_err(|_| ReviewSourceUnavailable::SerializationFailure)
        })
    }

    #[test]
    fn github_review_source_preserves_contract_fields_and_opaque_id() {
        let item = item(json!({
            "externalSource": {
                "integrationId": "github",
                "type": "pull-request",
                "externalId": "github-pr:opaque",
                "url": "https://github.com/acme/app/pull/17"
            },
            "metadata": {"author": "octocat", "githubRepositoryId": 42}
        }));
        let binding = binding("card-1", true);
        assert_eq!(
            evaluate(
                Some(&item),
                Some(&binding),
                Some("https://factory.example/")
            ),
            Ok(json!({
                "sessionUrl": "https://factory.example/factories/project%20id/workspaces/session%20id/threads/thread%20id",
                "triggeredBy": "octocat",
                "reviewTarget": {
                    "integrationId": "github",
                    "type": "pull-request",
                    "externalId": "github-pr:opaque",
                    "url": "https://github.com/acme/app/pull/17"
                },
                "boundRepository": {"provider": "github", "repositoryId": 42}
            }))
        );
        assert!(matches!(
            review_source(Some(&item), Some(&binding), Some("https://factory.example"))
                .map(|source| source.bound_repository),
            Ok(Some(_))
        ));
    }

    #[test]
    fn gitlab_review_source_preserves_host_and_project_scope() {
        let item = item(json!({
            "externalSource": {
                "integrationId": "gitlab",
                "type": "pull-request",
                "externalId": "gitlab-pr:opaque",
                "url": "https://gitlab.example/acme/app/-/merge_requests/17"
            },
            "metadata": {
                "author": "alice",
                "gitlabHost": "gitlab.example",
                "gitlabProjectId": 99
            }
        }));
        let binding = binding("card-1", true);
        assert_eq!(
            evaluate(Some(&item), Some(&binding), Some("https://factory.example")),
            Ok(json!({
                "sessionUrl": "https://factory.example/factories/project%20id/workspaces/session%20id/threads/thread%20id",
                "triggeredBy": "alice",
                "reviewTarget": {
                    "integrationId": "gitlab",
                    "type": "pull-request",
                    "externalId": "gitlab-pr:opaque",
                    "url": "https://gitlab.example/acme/app/-/merge_requests/17"
                },
                "boundRepository": {
                    "provider": "gitlab",
                    "host": "gitlab.example",
                    "projectId": 99
                }
            }))
        );
    }

    #[test]
    fn unavailable_binding_item_or_origin_is_not_fabricated() {
        let item = item(json!({
            "externalSource": {
                "integrationId": "github",
                "type": "pull-request",
                "externalId": "opaque",
                "url": "https://github.com/acme/app/pull/17"
            },
            "metadata": {"author": "octocat"}
        }));
        let active = binding("card-1", true);
        let inactive = binding("card-1", false);
        assert_eq!(
            evaluate(None, Some(&active), Some("https://factory.example")),
            Err(ReviewSourceUnavailable::WorkItemMissing)
        );
        assert_eq!(
            evaluate(Some(&item), None, Some("https://factory.example")),
            Err(ReviewSourceUnavailable::ActiveBindingMissing)
        );
        assert_eq!(
            evaluate(
                Some(&item),
                Some(&inactive),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::BindingInactive)
        );
        assert_eq!(
            evaluate(
                Some(&item),
                Some(&binding("other", true)),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::BindingMismatch)
        );
        assert_eq!(
            evaluate(Some(&item), Some(&active), None),
            Err(ReviewSourceUnavailable::MissingPublicOrigin)
        );
        let mut invalid_session = active.clone();
        invalid_session.session_id.clear();
        assert_eq!(
            evaluate(
                Some(&item),
                Some(&invalid_session),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::MissingSessionUrl)
        );
    }

    #[test]
    fn target_author_and_repository_binding_must_be_supported_and_well_formed() {
        let binding = binding("card-1", true);
        let no_target = item(json!({"metadata": {"author": "octocat"}}));
        assert_eq!(
            evaluate(
                Some(&no_target),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::MissingReviewTarget)
        );
        let attached_only = item(json!({
            "metadata": {"author": "octocat"},
            "workItem": {"sources": [{
                "integrationId": "github",
                "sourceType": "pull-request",
                "externalId": "attached-only"
            }]}
        }));
        assert_eq!(
            evaluate(
                Some(&attached_only),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::MissingReviewTarget)
        );
        let no_author = item(json!({
            "externalSource": {"integrationId": "github", "type": "pull-request", "externalId": "opaque", "url": "https://github.com/acme/app/pull/17"},
            "metadata": {"githubRepositoryId": 42}
        }));
        assert_eq!(
            evaluate(
                Some(&no_author),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::MissingSourceAuthor)
        );
        let malformed_metadata = item(json!({
            "externalSource": {"integrationId": "github", "type": "pull-request", "externalId": "opaque", "url": "https://github.com/acme/app/pull/17"},
            "metadata": "not-an-object"
        }));
        assert_eq!(
            evaluate(
                Some(&malformed_metadata),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::InvalidMetadataShape)
        );
        let unknown_provider = item(json!({
            "externalSource": {"integrationId": "other", "type": "pull-request", "externalId": "opaque", "url": "https://example.invalid/pr/1"},
            "metadata": {"author": "octocat"}
        }));
        assert_eq!(
            evaluate(
                Some(&unknown_provider),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::UnsupportedProvider)
        );
        let invalid_repository = item(json!({
            "externalSource": {"integrationId": "github", "type": "pull-request", "externalId": "opaque", "url": "https://github.com/acme/app/pull/17"},
            "metadata": {"author": "octocat", "githubRepositoryId": "42"}
        }));
        let fractional_repository = item(json!({
            "externalSource": {"integrationId": "github", "type": "pull-request", "externalId": "opaque", "url": "https://github.com/acme/app/pull/17"},
            "metadata": {"author": "octocat", "githubRepositoryId": 42.5}
        }));
        assert_eq!(
            evaluate(
                Some(&fractional_repository),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::IncompleteRepositoryBinding)
        );
        assert_eq!(
            evaluate(
                Some(&invalid_repository),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::IncompleteRepositoryBinding)
        );
    }

    #[test]
    fn absent_url_is_null_while_missing_metadata_is_unavailable() {
        let review_item = item(json!({
            "externalSource": {
                "integrationId": "github",
                "type": "pull-request",
                "externalId": "opaque"
            },
            "metadata": {"author": "octocat"}
        }));
        let binding = binding("card-1", true);
        let output = evaluate(
            Some(&review_item),
            Some(&binding),
            Some("https://factory.example"),
        );
        let missing_metadata = item(json!({
            "externalSource": {
                "integrationId": "github",
                "type": "pull-request",
                "externalId": "opaque"
            }
        }));
        assert_eq!(
            evaluate(
                Some(&missing_metadata),
                Some(&binding),
                Some("https://factory.example")
            ),
            Err(ReviewSourceUnavailable::MissingRepositoryMetadata)
        );
        assert_eq!(
            output.as_ref().map(|value| &value["boundRepository"]),
            Ok(&Value::Null)
        );
        assert_eq!(
            output.as_ref().map(|value| &value["reviewTarget"]["url"]),
            Ok(&Value::Null)
        );
        assert!(matches!(
            review_source(
                Some(&review_item),
                Some(&binding),
                Some("https://factory.example")
            )
            .map(|source| source.bound_repository),
            Ok(None)
        ));
    }
}
