use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubscribeInput {
    pub org_id: String,
    pub installation_external_id: String,
    pub project_repository_id: String,
    pub repository_external_id: String,
    pub repository_slug: String,
    pub change_request_id: String,
    pub session_id: String,
    pub owner_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub source: String,
    pub subscribed_by_user_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    pub id: String,
    pub org_id: String,
    pub target_key: String,
    pub session_id: Option<String>,
    pub resource_id: String,
    pub thread_id: String,
    pub status: String,
}

pub trait SubscriptionStore: Send + Sync {
    type Error: Send;

    fn list_by_target(
        &self,
        target_key: &str,
    ) -> impl Future<Output = Result<Vec<Subscription>, Self::Error>> + Send;
    fn create(
        &self,
        fields: Value,
    ) -> impl Future<Output = Result<Subscription, Self::Error>> + Send;
    fn update_status(
        &self,
        id: &str,
        status: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn delete(&self, id: &str) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

pub fn change_request_target_key(input: &SubscribeInput) -> String {
    scarlett_core::contracts::github_subscription_keys::change_request_target_key(
        &input.installation_external_id,
        &input.repository_external_id,
        &input.change_request_id,
    )
}

fn same_session(row: &Subscription, input: &SubscribeInput) -> bool {
    row.org_id == input.org_id
        && row
            .session_id
            .as_deref()
            .is_some_and(|session_id| session_id == input.session_id)
        && row.resource_id == input.resource_id
        && row.thread_id == input.thread_id
}

async fn settle_all<I, F, Fut, E>(items: I, mut f: F) -> Result<(), E>
where
    I: IntoIterator,
    F: FnMut(I::Item) -> Fut,
    Fut: Future<Output = Result<(), E>>,
{
    let mut futures = FuturesUnordered::new();
    for item in items {
        futures.push(f(item));
    }
    let mut first_failure: Option<E> = None;
    while let Some(result) = futures.next().await {
        if let Err(error) = result {
            first_failure.get_or_insert(error);
        }
    }
    first_failure.map_or(Ok(()), Err)
}

pub async fn subscribe_to_pull_request<S: SubscriptionStore>(
    input: &SubscribeInput,
    store: &S,
) -> Result<Subscription, S::Error> {
    let target_key = change_request_target_key(input);
    if let Some(existing) = store
        .list_by_target(&target_key)
        .await?
        .into_iter()
        .find(|row| same_session(row, input))
    {
        if existing.status != "open" {
            store.update_status(&existing.id, "open").await?;
        }
        return Ok(Subscription {
            status: "open".to_owned(),
            ..existing
        });
    }
    store.create(subscription_fields(&target_key, input)).await
}

pub async fn unsubscribe_from_pull_request<S: SubscriptionStore>(
    input: &SubscribeInput,
    store: &S,
) -> Result<(), S::Error> {
    let rows = store
        .list_by_target(&change_request_target_key(input))
        .await?;
    settle_all(rows.iter().filter(|row| same_session(row, input)), |row| {
        store.delete(&row.id)
    })
    .await
}

fn subscription_fields(target_key: &str, input: &SubscribeInput) -> Value {
    json!({
        "orgId": input.org_id,
        "targetKey": target_key,
        "sessionId": input.session_id,
        "resourceId": input.resource_id,
        "threadId": input.thread_id,
        "status": "open",
        "data": {
            "installationExternalId": input.installation_external_id,
            "projectRepositoryId": input.project_repository_id,
            "repositoryExternalId": input.repository_external_id,
            "repositorySlug": input.repository_slug,
            "changeRequestId": input.change_request_id,
            "ownerId": input.owner_id,
            "source": input.source,
            "subscribedByUserId": input.subscribed_by_user_id,
        },
    })
}
