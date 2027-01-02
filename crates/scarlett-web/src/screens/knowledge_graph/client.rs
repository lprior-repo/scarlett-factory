use super::types::*;
use serde::{Deserialize, de::DeserializeOwned};
use std::fmt::{self, Display};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientError {
    Unauthorized,
    Forbidden,
    NotFound,
    Unsupported,
    Failed(String),
}

impl ClientError {
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Unauthorized | Self::Forbidden | Self::NotFound | Self::Unsupported
        )
    }
}

impl Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized => formatter.write_str("Your session has expired. Sign in again."),
            Self::Forbidden => formatter.write_str("Permission Denied"),
            Self::NotFound => formatter.write_str("Not found"),
            Self::Unsupported => {
                formatter.write_str("This server does not support that capability")
            }
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

pub fn status_error(status: u16) -> ClientError {
    classify(status, None)
}

fn classify(status: u16, message: Option<String>) -> ClientError {
    match status {
        401 => ClientError::Unauthorized,
        403 => ClientError::Forbidden,
        404 => ClientError::NotFound,
        501 => ClientError::Unsupported,
        _ => ClientError::Failed(
            message.unwrap_or_else(|| format!("Request failed with status {status}")),
        ),
    }
}

async fn decode<T: DeserializeOwned>(response: gloo_net::http::Response) -> Result<T, ClientError> {
    if response.ok() {
        return response
            .json()
            .await
            .map_err(|error| ClientError::Failed(error.to_string()));
    }
    let status = response.status();
    let failure = response.json::<Failure>().await.ok();
    let message = failure.and_then(|failure| failure.message.or(failure.error));
    Err(classify(status, message))
}

async fn send<T: DeserializeOwned>(
    request: gloo_net::http::RequestBuilder,
) -> Result<T, ClientError> {
    let response = request
        .send()
        .await
        .map_err(|error| ClientError::Failed(error.to_string()))?;
    decode(response).await
}

pub fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn query(params: &[(&str, String)]) -> String {
    let encoded = params
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    if encoded.is_empty() {
        encoded
    } else {
        format!("?{encoded}")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeRequest {
    pub parent_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageRequest {
    pub note_cursor: Option<String>,
    pub note_limit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphRequest {
    pub root_id: Option<String>,
    pub max_pages: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActivityRequest {
    pub scope_id: Option<String>,
    pub page_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SequenceRequest {
    pub item_id: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub order: Option<String>,
    pub types: Vec<String>,
    pub untyped: bool,
    pub include_deleted: Option<bool>,
    pub q: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct HttpKnowledgeClient {
    base: String,
    project: String,
    organization: String,
}

impl Default for HttpKnowledgeClient {
    fn default() -> Self {
        Self {
            base: "/api/knowledge".to_owned(),
            project: String::new(),
            organization: String::new(),
        }
    }
}

impl HttpKnowledgeClient {
    pub fn new(
        base: impl Into<String>,
        project: impl Into<String>,
        organization: impl Into<String>,
    ) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_owned(),
            project: project.into(),
            organization: organization.into(),
        }
    }

    fn instance(&self, key: &str) -> String {
        format!("{}/{}", self.base, encode(key))
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    pub fn organization(&self) -> &str {
        &self.organization
    }

    pub fn events_url(&self, key: &str) -> String {
        events_url(&self.base, key)
    }

    async fn get<T: DeserializeOwned>(&self, url: String) -> Result<T, ClientError> {
        send(
            gloo_net::http::Request::get(&url)
                .header("accept", "application/json")
                .header("X-Scarlett-Project", &self.project)
                .header("X-Scarlett-Org", &self.organization),
        )
        .await
    }
}

#[allow(async_fn_in_trait)]
pub trait KnowledgeApi {
    async fn instances(&self) -> Result<KnowledgeInstances, ClientError>;
    async fn tree(
        &self,
        key: &str,
        request: &TreeRequest,
    ) -> Result<KnowledgeTreeChildren, ClientError>;
    async fn page(
        &self,
        key: &str,
        page_id: &str,
        request: &PageRequest,
    ) -> Result<KnowledgePageView, ClientError>;
    async fn graph(&self, key: &str, request: &GraphRequest)
    -> Result<KnowledgeGraph, ClientError>;
    async fn link_counts(
        &self,
        key: &str,
        page_ids: &[String],
    ) -> Result<KnowledgeLinkCounts, ClientError>;
    async fn page_links(&self, key: &str, page_id: &str)
    -> Result<KnowledgePageLinks, ClientError>;
    async fn item_links(
        &self,
        key: &str,
        page_id: &str,
        item_ids: &[String],
    ) -> Result<KnowledgeItemLinks, ClientError>;
    async fn search(
        &self,
        key: &str,
        q: &str,
        scope_ids: &[String],
        limit: u32,
    ) -> Result<KnowledgeSearchResults, ClientError>;
    async fn activity(
        &self,
        key: &str,
        request: &ActivityRequest,
    ) -> Result<KnowledgeActivity, ClientError>;
    async fn sequence(
        &self,
        key: &str,
        page_id: &str,
        request: &SequenceRequest,
    ) -> Result<KnowledgeSequenceResponse, ClientError>;
}

impl KnowledgeApi for HttpKnowledgeClient {
    async fn instances(&self) -> Result<KnowledgeInstances, ClientError> {
        self.get(self.base.clone()).await
    }

    async fn tree(
        &self,
        key: &str,
        request: &TreeRequest,
    ) -> Result<KnowledgeTreeChildren, ClientError> {
        let mut params = Vec::new();
        push(&mut params, "parentId", request.parent_id.clone());
        push(&mut params, "cursor", request.cursor.clone());
        push_number(&mut params, "limit", request.limit);
        self.get(format!("{}/tree{}", self.instance(key), query(&params)))
            .await
    }

    async fn page(
        &self,
        key: &str,
        page_id: &str,
        request: &PageRequest,
    ) -> Result<KnowledgePageView, ClientError> {
        let mut params = Vec::new();
        push(&mut params, "noteCursor", request.note_cursor.clone());
        push_number(&mut params, "noteLimit", request.note_limit);
        self.get(format!(
            "{}/pages/{}{}",
            self.instance(key),
            encode(page_id),
            query(&params)
        ))
        .await
    }

    async fn graph(
        &self,
        key: &str,
        request: &GraphRequest,
    ) -> Result<KnowledgeGraph, ClientError> {
        let mut params = Vec::new();
        push(&mut params, "rootId", request.root_id.clone());
        push_number(&mut params, "maxPages", request.max_pages);
        push(&mut params, "cursor", request.cursor.clone());
        self.get(format!("{}/graph{}", self.instance(key), query(&params)))
            .await
    }

    async fn link_counts(
        &self,
        key: &str,
        page_ids: &[String],
    ) -> Result<KnowledgeLinkCounts, ClientError> {
        let params = page_ids
            .iter()
            .map(|id| ("pageId", id.clone()))
            .collect::<Vec<_>>();
        self.get(format!(
            "{}/link-counts{}",
            self.instance(key),
            query(&params)
        ))
        .await
    }

    async fn page_links(
        &self,
        key: &str,
        page_id: &str,
    ) -> Result<KnowledgePageLinks, ClientError> {
        self.get(format!(
            "{}/pages/{}/links",
            self.instance(key),
            encode(page_id)
        ))
        .await
    }

    async fn item_links(
        &self,
        key: &str,
        page_id: &str,
        item_ids: &[String],
    ) -> Result<KnowledgeItemLinks, ClientError> {
        let params = item_ids
            .iter()
            .take(20)
            .map(|id| ("itemId", id.clone()))
            .collect::<Vec<_>>();
        self.get(format!(
            "{}/pages/{}/item-links{}",
            self.instance(key),
            encode(page_id),
            query(&params)
        ))
        .await
    }

    async fn search(
        &self,
        key: &str,
        q: &str,
        scope_ids: &[String],
        limit: u32,
    ) -> Result<KnowledgeSearchResults, ClientError> {
        let mut params = vec![("q", q.to_owned())];
        params.extend(scope_ids.iter().map(|id| ("scopeId", id.clone())));
        push_number(&mut params, "limit", Some(limit));
        self.get(format!("{}/search{}", self.instance(key), query(&params)))
            .await
    }

    async fn activity(
        &self,
        key: &str,
        request: &ActivityRequest,
    ) -> Result<KnowledgeActivity, ClientError> {
        let mut params = Vec::new();
        push(&mut params, "scopeId", request.scope_id.clone());
        push(&mut params, "pageId", request.page_id.clone());
        push(&mut params, "cursor", request.cursor.clone());
        push_number(&mut params, "limit", request.limit);
        self.get(format!("{}/activity{}", self.instance(key), query(&params)))
            .await
    }

    async fn sequence(
        &self,
        key: &str,
        page_id: &str,
        request: &SequenceRequest,
    ) -> Result<KnowledgeSequenceResponse, ClientError> {
        let mut params = Vec::new();
        push(&mut params, "itemId", request.item_id.clone());
        push(&mut params, "since", request.since.clone());
        push(&mut params, "until", request.until.clone());
        push(&mut params, "order", request.order.clone());
        params.extend(request.types.iter().map(|kind| ("type", kind.clone())));
        if request.untyped {
            params.push(("untyped", "true".to_owned()));
        }
        if let Some(include_deleted) = request.include_deleted {
            params.push(("includeDeleted", include_deleted.to_string()));
        }
        push(&mut params, "q", request.q.clone());
        push(&mut params, "cursor", request.cursor.clone());
        push_number(&mut params, "limit", request.limit);
        self.get(format!(
            "{}/pages/{}/sequence{}",
            self.instance(key),
            encode(page_id),
            query(&params)
        ))
        .await
    }
}

fn push(params: &mut Vec<(&'static str, String)>, key: &'static str, value: Option<String>) {
    if let Some(value) = value {
        params.push((key, value));
    }
}

fn push_number(params: &mut Vec<(&'static str, String)>, key: &'static str, value: Option<u32>) {
    if let Some(value) = value {
        params.push((key, value.to_string()));
    }
}

pub fn events_url(base: &str, key: &str) -> String {
    format!("{}/{}/events", base.trim_end_matches('/'), encode(key))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseEvent {
    pub name: String,
    pub data: String,
}

pub fn push_sse_text(buffer: &mut String, text: &str) -> Vec<SseEvent> {
    buffer.push_str(text);
    let mut events = Vec::new();
    loop {
        let lf = buffer.find("\n\n").map(|index| (index, 2));
        let crlf = buffer.find("\r\n\r\n").map(|index| (index, 4));
        let Some((index, width)) = (match (lf, crlf) {
            (Some(left), Some(right)) => Some(if left.0 <= right.0 { left } else { right }),
            (Some(left), None) => Some(left),
            (None, Some(right)) => Some(right),
            (None, None) => None,
        }) else {
            break;
        };
        let frame = buffer[..index].to_owned();
        buffer.drain(..index + width);
        if let Some(event) = parse_sse_frame(&frame) {
            events.push(event);
        }
    }
    events
}

fn parse_sse_frame(frame: &str) -> Option<SseEvent> {
    let mut name = "message".to_owned();
    let mut data: Vec<String> = Vec::new();
    for raw in frame.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix("data:") {
            data.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        } else if let Some(rest) = line.strip_prefix("event:") {
            name = rest.strip_prefix(' ').unwrap_or(rest).trim().to_owned();
        }
    }
    if data.is_empty() {
        return None;
    }
    Some(SseEvent {
        name,
        data: data.join("\n"),
    })
}

pub async fn execute(
    client: &HttpKnowledgeClient,
    work: &super::controller::Work,
) -> super::controller::WorkResult {
    use super::controller::{Work, WorkResult};
    match work {
        Work::Instances => WorkResult::Instances(client.instances().await),
        Work::Graph { key, cursor } => WorkResult::Graph(
            client
                .graph(key, &GraphRequest { cursor: cursor.clone(), ..GraphRequest::default() })
                .await,
        ),
        Work::Tree {
            key,
            request,
            parent_id,
            cursor,
            ..
        } => WorkResult::Tree {
            parent_id: parent_id.clone(),
            cursor: cursor.clone(),
            result: client.tree(key, request).await,
        },
        Work::Page {
            key,
            page_id,
            request,
        } => WorkResult::Page(client.page(key, page_id, request).await),
        Work::MoreNotes {
            key,
            page_id,
            request,
        } => WorkResult::MoreNotes(client.page(key, page_id, request).await),
        Work::Activity { key, request } => {
            WorkResult::Activity(client.activity(key, request).await)
        }
        Work::Search { key, query } => WorkResult::Search(
            client
                .search(key, query, &[], super::controller::SEARCH_LIMIT)
                .await,
        ),
        Work::Sequence {
            key,
            page_id,
            index,
            request,
        } => WorkResult::Sequence {
            index: *index,
            result: client.sequence(key, page_id, request).await,
        },
        Work::FocusedItem {
            key,
            page_id,
            item_id,
        } => WorkResult::FocusedItem(
            client
                .sequence(
                    key,
                    page_id,
                    &super::controller::focus_request(item_id.clone()),
                )
                .await,
        ),
        Work::TimelineItems {
            key,
            page_id,
            request,
            append,
        } => WorkResult::TimelineItems {
            append: *append,
            result: client.sequence(key, page_id, request).await,
        },
        Work::TimelineLinks {
            key,
            page_id,
            item_ids,
        } => WorkResult::TimelineLinks(client.item_links(key, page_id, item_ids).await),
        Work::LinkCounts { key, batches } => {
            let mut results = Vec::with_capacity(batches.len());
            for batch in batches {
                results.push(client.link_counts(key, batch).await);
            }
            WorkResult::LinkCounts(results)
        }
        Work::PageLinks { key, page_id } => {
            WorkResult::PageLinks(client.page_links(key, page_id).await)
        }
        Work::LinkedPage {
            key,
            reference,
            request,
        } => WorkResult::LinkedPage {
            reference: reference.clone(),
            result: client.page(key, reference, request).await,
        },
    }
}

pub fn link_counts_text(links: LinkCount, not_shown: usize) -> String {
    let incoming = if links.incoming == 1 { "link" } else { "links" };
    let outgoing = if links.outgoing == 1 { "link" } else { "links" };
    let mut text = format!(
        "{} {incoming} in, {} {outgoing} out",
        links.incoming, links.outgoing
    );
    if not_shown > 0 {
        text.push_str(&format!(" ({not_shown} not shown)"));
    }
    text
}

pub fn sequence_item_text(item: &KnowledgeSequenceItem) -> String {
    item.title
        .clone()
        .or_else(|| {
            item.body
                .as_deref()
                .and_then(|body| body.lines().next())
                .map(str::to_owned)
        })
        .or_else(|| item.item_type.clone())
        .unwrap_or_else(|| item.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_use_upstream_names_and_escape_path_components() {
        assert_eq!(
            events_url("/api/knowledge", "a/b"),
            "/api/knowledge/a%2Fb/events"
        );
        assert_eq!(
            query(&[("pageId", "a b".into()), ("pageId", "c".into())]),
            "?pageId=a%20b&pageId=c"
        );
    }

    #[test]
    fn sse_frames_join_data_lines_and_keep_event_names() {
        let mut buffer = String::new();
        assert!(push_sse_text(&mut buffer, "event: change\nda").is_empty());
        let events = push_sse_text(&mut buffer, "ta: {\"a\":1}\ndata: second\n\n");
        assert_eq!(
            events,
            vec![SseEvent {
                name: "change".into(),
                data: "{\"a\":1}\nsecond".into()
            }]
        );
        assert!(buffer.is_empty());
    }

    #[test]
    fn sse_frames_accept_crlf_and_skip_comment_only_frames() {
        let mut buffer = String::new();
        let events = push_sse_text(
            &mut buffer,
            ": keep-alive\r\n\r\nevent: connected\r\ndata: {}\r\n\r\nrest",
        );
        assert_eq!(
            events,
            vec![SseEvent {
                name: "connected".into(),
                data: "{}".into()
            }]
        );
        assert_eq!(buffer, "rest");
    }

    #[test]
    fn sequence_text_falls_back_to_body_then_type() {
        let item = KnowledgeSequenceItem {
            body: Some("first line\nsecond".into()),
            item_type: Some("deploy".into()),
            ..Default::default()
        };
        assert_eq!(sequence_item_text(&item), "first line");
    }
}
