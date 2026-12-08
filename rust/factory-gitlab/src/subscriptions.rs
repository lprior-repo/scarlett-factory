//! Merge-request subscriptions: target keys, URLs, and storage-driven
//! subscribe, unsubscribe, list, and retire operations.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/subscriptions.js`
//! (`src/integrations/gitlab/subscriptions.ts`).
//!
//! The storage layer is the narrow [`SubscriptionStore`] trait. Its
//! implementation (the integration storage's `subscriptions` table) is an open
//! dependency; see `rust/MAP.md`.

use std::fmt;
use std::future::Future;

use serde::{Deserialize, Serialize};

/// A GitLab numeric id as the original passes it through: a JSON number from
/// the API, or a string. Renders identically to the JS template literal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GitLabId {
    Number(u64),
    Text(String),
}

impl fmt::Display for GitLabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::Text(s) => f.write_str(s),
        }
    }
}

/// Identifies the thread that holds a subscription (`sameSession`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionKey {
    pub org_id: String,
    pub session_id: Option<String>,
    pub resource_id: String,
    pub thread_id: String,
}

/// Identifies a GitLab merge request (the target key inputs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequestRef {
    pub host: String,
    pub project_id: GitLabId,
    pub change_request_id: GitLabId,
}

/// Merge-request fields stored in the subscription's `data` column.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequestDetails {
    pub project_path: String,
    pub project_repository_id: String,
    pub installation_external_id: String,
    pub owner_id: String,
    pub source: String,
}

/// Input to [`subscribe_to_merge_request`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeInput {
    #[serde(flatten)]
    pub session: SessionKey,
    #[serde(flatten)]
    pub mr: MergeRequestRef,
    #[serde(flatten)]
    pub details: MergeRequestDetails,
    pub subscribed_by_user_id: Option<String>,
}

/// Input to [`list_merge_request_subscriptions`]: the org scope plus the MR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetScope {
    pub org_id: String,
    #[serde(flatten)]
    pub mr: MergeRequestRef,
}

/// Input to [`retire_merge_request_subscriptions`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetireAllInput {
    #[serde(flatten)]
    pub mr: MergeRequestRef,
    pub merged: bool,
}

/// Lookup scope for [`list_merge_request_subscriptions_for_thread`].
///
/// The original branches on whether the input carries a `sessionId` key at all
/// (`"sessionId" in input`), so a present-but-null session id still takes the
/// session branch. Callers pick the variant explicitly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadScope {
    BySession {
        org_id: String,
        session_id: Option<String>,
        thread_id: String,
    },
    ByResource {
        org_id: String,
        resource_id: String,
        thread_id: String,
    },
}

/// Row fields written on create (everything but the storage id).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionFields {
    pub org_id: String,
    pub target_key: String,
    pub session_id: Option<String>,
    pub resource_id: String,
    pub thread_id: String,
    pub status: String,
    pub data: SubscriptionData,
}

/// The `data` payload of a subscription row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionData {
    pub host: String,
    pub project_id: GitLabId,
    pub project_path: String,
    pub project_repository_id: String,
    pub installation_external_id: String,
    pub change_request_id: GitLabId,
    pub owner_id: String,
    pub source: String,
    pub subscribed_by_user_id: Option<String>,
}

/// A stored subscription row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    #[serde(flatten)]
    pub fields: SubscriptionFields,
}

/// Narrow port for the subscription table. Methods mirror
/// `integrationStorage.subscriptions` as the original calls it.
pub trait SubscriptionStore: Sync {
    type Error: Send;

    fn list_by_target(
        &self,
        target_key: &str,
    ) -> impl Future<Output = Result<Vec<Subscription>, Self::Error>> + Send;
    fn list_by_session(
        &self,
        session_id: Option<&str>,
    ) -> impl Future<Output = Result<Vec<Subscription>, Self::Error>> + Send;
    fn list_by_thread(
        &self,
        resource_id: &str,
        thread_id: &str,
    ) -> impl Future<Output = Result<Vec<Subscription>, Self::Error>> + Send;
    fn create(
        &self,
        fields: SubscriptionFields,
    ) -> impl Future<Output = Result<Subscription, Self::Error>> + Send;
    fn update_status(
        &self,
        id: &str,
        status: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn delete(&self, id: &str) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Lowercases, trims, and drops one trailing dot.
pub fn normalize_subscription_host(host: &str) -> String {
    let lowered = host.trim().to_lowercase();
    lowered.strip_suffix('.').unwrap_or(&lowered).to_owned()
}

/// `change-request:gitlab:<host>:<projectId>:<changeRequestId>`.
pub fn merge_request_target_key(mr: &MergeRequestRef) -> String {
    format!(
        "change-request:gitlab:{}:{}:{}",
        normalize_subscription_host(&mr.host),
        mr.project_id,
        mr.change_request_id
    )
}

/// `https://<host>/<projectPath>/-/merge_requests/<changeRequestId>`, with
/// leading and trailing slashes stripped from the project path.
pub fn merge_request_url(host: &str, project_path: &str, change_request_id: &GitLabId) -> String {
    format!(
        "https://{}/{}/-/merge_requests/{}",
        normalize_subscription_host(host),
        project_path.trim_matches('/'),
        change_request_id
    )
}

fn same_session(row: &Subscription, session: &SessionKey) -> bool {
    row.fields.org_id == session.org_id
        && row.fields.session_id == session.session_id
        && row.fields.resource_id == session.resource_id
        && row.fields.thread_id == session.thread_id
}

/// Subscribes a thread to a merge request. An existing row for the same thread
/// is reopened (if not already open) instead of duplicated.
pub async fn subscribe_to_merge_request<S: SubscriptionStore>(
    input: &SubscribeInput,
    store: &S,
) -> Result<Subscription, S::Error> {
    let target_key = merge_request_target_key(&input.mr);
    let existing = store
        .list_by_target(&target_key)
        .await?
        .into_iter()
        .find(|row| same_session(row, &input.session));
    if let Some(mut existing) = existing {
        if existing.fields.status != "open" {
            store.update_status(&existing.id, "open").await?;
        }
        existing.fields.status = "open".to_owned();
        return Ok(existing);
    }
    store
        .create(SubscriptionFields {
            org_id: input.session.org_id.clone(),
            target_key,
            session_id: input.session.session_id.clone(),
            resource_id: input.session.resource_id.clone(),
            thread_id: input.session.thread_id.clone(),
            status: "open".to_owned(),
            data: SubscriptionData {
                host: normalize_subscription_host(&input.mr.host),
                project_id: input.mr.project_id.clone(),
                project_path: input.details.project_path.clone(),
                project_repository_id: input.details.project_repository_id.clone(),
                installation_external_id: input.details.installation_external_id.clone(),
                change_request_id: input.mr.change_request_id.clone(),
                owner_id: input.details.owner_id.clone(),
                source: input.details.source.clone(),
                subscribed_by_user_id: input.subscribed_by_user_id.clone(),
            },
        })
        .await
}

/// Deletes every row for this thread on the merge request. Every delete is
/// started even after one fails; the first error is returned (`Promise.all`).
pub async fn unsubscribe_from_merge_request<S: SubscriptionStore>(
    session: &SessionKey,
    mr: &MergeRequestRef,
    store: &S,
) -> Result<(), S::Error> {
    let rows = store.list_by_target(&merge_request_target_key(mr)).await?;
    let mut first = None;
    for row in rows.iter().filter(|row| same_session(row, session)) {
        if let Err(error) = store.delete(&row.id).await {
            first.get_or_insert(error);
        }
    }
    first.map_or(Ok(()), Err)
}

/// Subscriptions for a thread: by session id when the scope carries one,
/// otherwise by resource and thread, falling back to session-id matching on
/// the resource id when no resource-thread row exists.
pub async fn list_merge_request_subscriptions_for_thread<S: SubscriptionStore>(
    scope: &ThreadScope,
    store: &S,
) -> Result<Vec<Subscription>, S::Error> {
    match scope {
        ThreadScope::BySession {
            org_id,
            session_id,
            thread_id,
        } => Ok(store
            .list_by_session(session_id.as_deref())
            .await?
            .into_iter()
            .filter(|row| row.fields.org_id == *org_id && row.fields.thread_id == *thread_id)
            .collect()),
        ThreadScope::ByResource {
            org_id,
            resource_id,
            thread_id,
        } => {
            let matching: Vec<Subscription> = store
                .list_by_thread(resource_id, thread_id)
                .await?
                .into_iter()
                .filter(|row| {
                    row.fields.org_id == *org_id
                        && row.fields.resource_id == *resource_id
                        && row.fields.thread_id == *thread_id
                })
                .collect();
            if !matching.is_empty() {
                return Ok(matching);
            }
            Ok(store
                .list_by_session(Some(resource_id))
                .await?
                .into_iter()
                .filter(|row| row.fields.org_id == *org_id && row.fields.thread_id == *thread_id)
                .collect())
        }
    }
}

/// Open subscriptions for the merge request within the org.
pub async fn list_merge_request_subscriptions<S: SubscriptionStore>(
    scope: &TargetScope,
    store: &S,
) -> Result<Vec<Subscription>, S::Error> {
    Ok(store
        .list_by_target(&merge_request_target_key(&scope.mr))
        .await?
        .into_iter()
        .filter(|row| row.fields.org_id == scope.org_id && row.fields.status == "open")
        .collect())
}

/// Subscriptions for the merge request, open only unless `include_terminal`.
pub async fn list_merge_request_subscriptions_for_webhook<S: SubscriptionStore>(
    mr: &MergeRequestRef,
    include_terminal: bool,
    store: &S,
) -> Result<Vec<Subscription>, S::Error> {
    let rows = store.list_by_target(&merge_request_target_key(mr)).await?;
    if include_terminal {
        return Ok(rows);
    }
    Ok(rows
        .into_iter()
        .filter(|row| row.fields.status == "open")
        .collect())
}

/// Sets one subscription's status.
pub async fn retire_merge_request_subscription<S: SubscriptionStore>(
    id: &str,
    status: &str,
    store: &S,
) -> Result<(), S::Error> {
    store.update_status(id, status).await
}

/// Moves every open subscription for the merge request to `merged` or `closed`.
/// Used by the reconcile sweep for merge requests that ended outside the
/// webhook path. Every update is started even after one fails.
pub async fn retire_merge_request_subscriptions<S: SubscriptionStore>(
    input: &RetireAllInput,
    store: &S,
) -> Result<(), S::Error> {
    let rows = store
        .list_by_target(&merge_request_target_key(&input.mr))
        .await?;
    let status = if input.merged { "merged" } else { "closed" };
    let mut first = None;
    for row in rows.iter().filter(|row| row.fields.status == "open") {
        if let Err(error) = store.update_status(&row.id, status).await {
            first.get_or_insert(error);
        }
    }
    first.map_or(Ok(()), Err)
}
