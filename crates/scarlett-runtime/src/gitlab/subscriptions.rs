use std::fmt;

use serde::{Deserialize, Serialize};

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionKey {
    pub org_id: String,
    pub session_id: Option<String>,
    pub resource_id: String,
    pub thread_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequestRef {
    pub host: String,
    pub project_id: GitLabId,
    pub change_request_id: GitLabId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequestDetails {
    pub project_path: String,
    pub project_repository_id: String,
    pub installation_external_id: String,
    pub owner_id: String,
    pub source: String,
}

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    #[serde(flatten)]
    pub fields: SubscriptionFields,
}

pub trait SubscriptionStore {
    type Error;

    fn list_by_target(&self, target_key: &str) -> Result<Vec<Subscription>, Self::Error>;
    fn list_by_session(&self, session_id: Option<&str>) -> Result<Vec<Subscription>, Self::Error>;
    fn list_by_thread(
        &self,
        resource_id: &str,
        thread_id: &str,
    ) -> Result<Vec<Subscription>, Self::Error>;
    fn create(&self, fields: SubscriptionFields) -> Result<Subscription, Self::Error>;
    fn update_status(&self, id: &str, status: &str) -> Result<(), Self::Error>;
    fn delete(&self, id: &str) -> Result<(), Self::Error>;
}

pub fn normalize_subscription_host(host: &str) -> String {
    let lowered = host.trim().to_lowercase();
    match lowered.strip_suffix('.') {
        Some(host) => host.to_owned(),
        None => lowered,
    }
}

pub fn merge_request_target_key(mr: &MergeRequestRef) -> String {
    format!(
        "change-request:gitlab:{}:{}:{}",
        normalize_subscription_host(&mr.host),
        mr.project_id,
        mr.change_request_id
    )
}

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

fn settle_all<I, F, E>(items: I, mut f: F) -> Result<(), E>
where
    I: IntoIterator,
    F: FnMut(I::Item) -> Result<(), E>,
{
    let mut first = None;
    for item in items {
        if let Err(error) = f(item) {
            first.get_or_insert(error);
        }
    }
    first.map_or(Ok(()), Err)
}

pub fn subscribe_to_merge_request<S: SubscriptionStore>(
    input: &SubscribeInput,
    store: &S,
) -> Result<Subscription, S::Error> {
    let target_key = merge_request_target_key(&input.mr);
    let existing = store
        .list_by_target(&target_key)?
        .into_iter()
        .find(|row| same_session(row, &input.session));
    if let Some(mut existing) = existing {
        if existing.fields.status != "open" {
            store.update_status(&existing.id, "open")?;
        }
        existing.fields.status = "open".to_owned();
        return Ok(existing);
    }
    store.create(SubscriptionFields {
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
}

pub fn unsubscribe_from_merge_request<S: SubscriptionStore>(
    session: &SessionKey,
    mr: &MergeRequestRef,
    store: &S,
) -> Result<(), S::Error> {
    let rows = store.list_by_target(&merge_request_target_key(mr))?;
    settle_all(
        rows.iter().filter(|row| same_session(row, session)),
        |row| store.delete(&row.id),
    )
}

pub fn list_merge_request_subscriptions_for_webhook<S: SubscriptionStore>(
    mr: &MergeRequestRef,
    include_terminal: bool,
    store: &S,
) -> Result<Vec<Subscription>, S::Error> {
    let rows = store.list_by_target(&merge_request_target_key(mr))?;
    if include_terminal {
        return Ok(rows);
    }
    Ok(rows
        .into_iter()
        .filter(|row| row.fields.status == "open")
        .collect())
}

pub fn retire_merge_request_subscription<S: SubscriptionStore>(
    id: &str,
    status: &str,
    store: &S,
) -> Result<(), S::Error> {
    store.update_status(id, status)
}
