use gloo_net::http::Request;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::transport::{ApiError, decode, encode, get, post, project_path};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CardSession {
    pub session_id: String,
    pub thread_id: String,
}

fn deserialize_card_sessions<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, CardSession>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let sessions = serde_json::Value::deserialize(deserializer)?;
    let Some(sessions) = sessions.as_object() else {
        return Ok(BTreeMap::new());
    };
    Ok(sessions
        .iter()
        .filter_map(|(role, value)| {
            serde_json::from_value(value.clone())
                .ok()
                .map(|session| (role.clone(), session))
        })
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CardSessionView<'a> {
    pub role: &'a str,
    pub session_id: &'a str,
    pub thread_id: &'a str,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Card {
    pub id: String,
    #[serde(rename = "workItemId")]
    pub work_item_id: Option<String>,
    pub board: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub stages: Vec<String>,
    pub revision: u64,
    #[serde(default, deserialize_with = "deserialize_card_sessions")]
    pub sessions: BTreeMap<String, CardSession>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub metadata: CardMetadata,
    #[serde(
        default,
        rename = "workItem",
        deserialize_with = "deserialize_or_default"
    )]
    pub work_item: CardWorkItem,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CardMetadata {
    pub open_pull_request_number: Option<u64>,
    pub pull_request_head_sha: Option<String>,
    pub reviewed_pull_request_number: Option<u64>,
    pub reviewed_head_sha: Option<String>,
    pub review_verdict: Option<String>,
    pub review_findings: Option<String>,
    pub review_comment_failure: Option<String>,
    pub review_rubric: Option<scarlett_core::review_rubric::ReviewRubric>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct CardWorkItem {
    #[serde(default)]
    pub sources: Vec<CardSource>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct CardSource {
    pub url: Option<String>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub metadata: CardSourceMetadata,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CardSourceMetadata {
    pub github_pull_request_number: Option<u64>,
    pub gitlab_merge_request_iid: Option<u64>,
}

fn deserialize_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Card {
    pub(crate) fn session_views(&self) -> impl Iterator<Item = CardSessionView<'_>> + '_ {
        self.sessions.iter().map(|(role, session)| CardSessionView {
            role,
            session_id: &session.session_id,
            thread_id: &session.thread_id,
        })
    }
}

#[cfg(test)]
mod card_session_tests {
    use super::*;

    #[test]
    fn card_sessions_decode_native_slots_and_skip_older_entries() {
        let card: Card = serde_json::from_value(serde_json::json!({
            "id": "board-card",
            "title": "Card",
            "stages": ["planning"],
            "revision": 1,
            "sessions": {
                "work": {
                    "sessionId": "session-1",
                    "threadId": "thread-1",
                    "branch": "feature/run-start",
                    "startedBy": "local"
                },
                "review": {
                    "sessionId": "session-2",
                    "threadId": "thread-2"
                },
                "legacy": {"threadId": "thread-legacy"},
                "null-slot": null,
                "string-slot": "old"
            }
        }))
        .expect("wire card with mixed slots");

        let sessions: Vec<_> = card.session_views().collect();
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().any(|session| {
            session.role == "work"
                && session.session_id == "session-1"
                && session.thread_id == "thread-1"
        }));
        assert!(sessions.iter().any(|session| {
            session.role == "review"
                && session.session_id == "session-2"
                && session.thread_id == "thread-2"
        }));
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutomationRunResult {
    pub status: String,
    pub code: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StartAutomationRun<'a> {
    request_id: String,
    expected_revision: u64,
    role: &'a str,
    skill_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<&'a str>,
}

pub(crate) fn automation_request_id() -> Result<String, ApiError> {
    web_sys::window()
        .and_then(|window| window.crypto().ok())
        .map(|crypto| crypto.random_uuid())
        .ok_or(ApiError::RandomId)
}

fn automation_run_request<'a>(
    project: &str,
    work_item: &str,
    request_id: String,
    revision: u64,
    role: &'a str,
    skill: &'a str,
    arguments: &'a str,
) -> (String, StartAutomationRun<'a>) {
    (
        format!(
            "{}/work-items/{}/automation-runs",
            project_path(project),
            encode(work_item)
        ),
        StartAutomationRun {
            request_id,
            expected_revision: revision,
            role,
            skill_name: skill,
            arguments: (!arguments.is_empty()).then_some(arguments),
        },
    )
}

pub(crate) async fn start_automation_run(
    project: &str,
    work_item: &str,
    request_id: String,
    revision: u64,
    role: &str,
    skill: &str,
    arguments: &str,
) -> Result<AutomationRunResult, ApiError> {
    let (path, body) = automation_run_request(
        project, work_item, request_id, revision, role, skill, arguments,
    );
    post(&path, &body).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DecisionStatus {
    pub id: String,
    pub work_item_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub failure_code: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecisionPage {
    decisions: Vec<DecisionStatus>,
    next_cursor: Option<String>,
}

const MAX_DECISION_PAGES: usize = 20;

pub(crate) async fn latest_work_item_decision(
    project: &str,
    work_item_id: &str,
    automation_request_id: Option<&str>,
) -> Result<Option<DecisionStatus>, ApiError> {
    let path = format!("{}/decisions", project_path(project));
    let matches_card = |row: &DecisionStatus| {
        row.work_item_id.as_deref() == Some(work_item_id) && row.kind == "invokeSkill"
    };
    if let Some(request_id) = automation_request_id {
        let response = Request::get(&path)
            .query([("automationRequestId", request_id), ("limit", "1")])
            .header("accept", "application/json")
            .send()
            .await?;
        return Ok(decode::<DecisionPage>(response)
            .await?
            .decisions
            .into_iter()
            .find(matches_card));
    }
    let mut cursor: Option<String> = None;
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    let mut pages = 0usize;
    loop {
        pages += 1;
        if pages > MAX_DECISION_PAGES {
            return Ok(None);
        }
        let mut request = Request::get(&path).query([
            (
                "statuses",
                "pending,proposed,retry,leased,succeeded,failed,dismissed,superseded",
            ),
            ("limit", "50"),
        ]);
        if let Some(value) = &cursor {
            request = request.query([("before", value.as_str())]);
        }
        let page =
            decode::<DecisionPage>(request.header("accept", "application/json").send().await?)
                .await?;
        if let Some(decision) = page.decisions.into_iter().find(matches_card) {
            return Ok(Some(decision));
        }
        let Some(next) = page.next_cursor.filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        if !seen_cursors.insert(next.clone()) {
            return Ok(None);
        }
        cursor = Some(next);
    }
}
#[derive(Serialize)]
struct CreateCard<'a> {
    title: &'a str,
    description: &'a str,
    board: &'a str,
    metadata: serde_json::Value,
}

#[derive(Deserialize)]
struct CardResponse {
    #[serde(rename = "workItem")]
    work_item: Card,
}

#[derive(Deserialize)]
struct WorkItemsResponse {
    #[serde(rename = "workItems")]
    work_items: Vec<Card>,
}

fn find_work_item_card(work_items: Vec<Card>, id: &str) -> Option<Card> {
    work_items
        .into_iter()
        .find(|card| card.id == id || card.work_item_id.as_deref() == Some(id))
}

pub(crate) async fn card_for_route(project: &str, id: &str) -> Result<Card, ApiError> {
    let path = format!("{}/work-items", project_path(project));
    let filtered = get::<WorkItemsResponse>(&format!("{path}?workItemId={}", encode(id))).await?;
    if let Some(card) = find_work_item_card(filtered.work_items, id) {
        return Ok(card);
    }
    let all = get::<WorkItemsResponse>(&path).await?;
    if let Some(card) = find_work_item_card(all.work_items, id) {
        return Ok(card);
    }
    Err(ApiError::Http {
        status: 404,
        message: Some("Work item not found".to_owned()),
    })
}
#[cfg(test)]
mod work_item_response_tests {
    use super::{DecisionPage, WorkItemsResponse, find_work_item_card};

    #[test]
    fn decision_page_deserializes_the_server_cursor_for_following_pages() {
        let page: DecisionPage = serde_json::from_value(serde_json::json!({
            "decisions": [],
            "nextCursor": "2026-12-21T00:00:00Z"
        }))
        .unwrap();

        assert_eq!(page.next_cursor.as_deref(), Some("2026-12-21T00:00:00Z"));
    }

    #[test]
    fn card_response_keeps_work_item_id_with_card_when_resolving_route_alias() {
        let response: WorkItemsResponse = serde_json::from_value(serde_json::json!({
            "workItems": [{
                "id": "legacy-alias",
                "workItemId": "37000000-0000-4000-8000-000000000001",
                "board": "default",
                "title": "Example",
                "description": "Description",
                "stages": ["todo"],
                "revision": 4
            }]
        }))
        .unwrap();

        let resolved = find_work_item_card(response.work_items, "legacy-alias").unwrap();

        assert_eq!(resolved.id, "legacy-alias");
        assert_eq!(
            resolved.work_item_id.as_deref(),
            Some("37000000-0000-4000-8000-000000000001")
        );
    }
}

pub(crate) async fn create_card(
    id: &str,
    board: &str,
    title: &str,
    description: &str,
    flow_item: &str,
    plan_type: &str,
) -> Result<Card, ApiError> {
    let path = format!("{}/work-items", project_path(id));
    Ok(post::<CardResponse>(
        &path,
        &CreateCard {
            title,
            description,
            board,
            metadata: serde_json::json!({"flowItem":flow_item,"planType":plan_type}),
        },
    )
    .await?
    .work_item)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MoveCard<'a> {
    board: &'a str,
    stage: &'a str,
    expected_revision: u64,
    request_id: String,
    cause: &'static str,
    reenter: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum MoveResponse {
    Settled {
        result: MoveResult,
    },
    Pending {
        #[serde(rename = "inputId")]
        input_id: String,
    },
}

#[derive(Deserialize)]
pub(crate) struct MoveResult {
    pub status: String,
    pub code: Option<String>,
    pub reason: Option<String>,
}

pub(crate) async fn move_card(
    id: &str,
    board: &str,
    card_id: &str,
    expected_revision: u64,
    stage: &str,
    reenter: bool,
) -> Result<MoveResponse, ApiError> {
    let request_id = web_sys::window()
        .and_then(|window| window.crypto().ok())
        .ok_or(ApiError::RandomId)?
        .random_uuid();
    let path = format!(
        "{}/work-items/{}/transition",
        project_path(id),
        encode(card_id)
    );
    post(
        &path,
        &MoveCard {
            board,
            stage,
            expected_revision,
            request_id,
            cause: "Moved in Scarlett",
            reenter,
        },
    )
    .await
}

#[cfg(test)]
mod start_automation_run_tests {
    use super::automation_run_request;

    #[test]
    fn retry_request_serializes_stable_identity_and_encodes_work_item_route() {
        let (path, body) = automation_run_request(
            "project-id",
            "work/item ?",
            "stable-request-id".to_owned(),
            12,
            "work",
            "factory-implement",
            "--safe",
        );

        assert_eq!(
            path,
            "/web/factory/projects/project-id/work-items/work%2Fitem%20%3F/automation-runs"
        );
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            serde_json::json!({
                "requestId": "stable-request-id",
                "expectedRevision": 12,
                "role": "work",
                "skillName": "factory-implement",
                "arguments": "--safe"
            })
        );
    }

    #[test]
    fn retry_request_omits_empty_arguments_from_the_same_run_contract() {
        let (path, body) = automation_run_request(
            "project-id",
            "card-id",
            "stable-request-id".to_owned(),
            12,
            "work",
            "factory-implement",
            "",
        );

        assert_eq!(
            path,
            "/web/factory/projects/project-id/work-items/card-id/automation-runs"
        );
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            serde_json::json!({
                "requestId": "stable-request-id",
                "expectedRevision": 12,
                "role": "work",
                "skillName": "factory-implement"
            })
        );
    }
}
