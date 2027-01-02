use std::fmt::{self, Display};

use gloo_net::http::{Method, RequestBuilder};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use super::model::{
    Agent, AgentPage, Direction, PER_PAGE, Params, PromptBlock, PromptPage, Version, VersionPage,
};

const BLOCKS: &str = "/api/stored/prompt-blocks";
const AGENTS_PER_PAGE: usize = 100;
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Unreachable(String),
    Refused { status: u16, message: String },
    Unreadable(String),
    NothingToPublish,
}

impl Failure {
    pub(super) const fn status(&self) -> Option<u16> {
        match self {
            Self::Refused { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub(super) const fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }
}

impl Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(message)
            | Self::Unreadable(message)
            | Self::Refused { message, .. } => formatter.write_str(message),
            Self::NothingToPublish => formatter.write_str("No version found to publish"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verb {
    Get,
    Post,
    Patch,
    Delete,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Call {
    pub(super) verb: Verb,
    pub(super) url: String,
    pub(super) project: String,
    pub(super) body: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Reply {
    pub(super) status: u16,
    pub(super) body: String,
}

pub(super) trait Transport {
    async fn send(&self, call: Call) -> Result<Reply, Failure>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Browser;

impl Transport for Browser {
    async fn send(&self, call: Call) -> Result<Reply, Failure> {
        let unreachable = |error: gloo_net::Error| {
            tracing::warn!(%error, "Prompt block request failed");
            Failure::Unreachable("Could not reach Scarlett. Check your connection.".into())
        };
        let request = RequestBuilder::new(&call.url)
            .method(match call.verb {
                Verb::Get => Method::GET,
                Verb::Post => Method::POST,
                Verb::Patch => Method::PATCH,
                Verb::Delete => Method::DELETE,
            })
            .header("accept", "application/json")
            .header("X-Scarlett-Project", &call.project);
        let response = match &call.body {
            Some(body) => request.json(body).map_err(unreachable)?.send().await,
            None => request.send().await,
        }
        .map_err(unreachable)?;
        Ok(Reply {
            status: response.status(),
            body: response.text().await.map_err(unreachable)?,
        })
    }
}

#[derive(Deserialize)]
struct Refusal {
    error: Option<Value>,
    message: Option<String>,
}

fn refusal(reply: &Reply) -> Failure {
    let message = serde_json::from_str::<Refusal>(&reply.body)
        .ok()
        .and_then(|refusal| match refusal.error {
            Some(Value::String(error)) => Some(error),
            Some(Value::Object(error)) => error
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned),
            _ => refusal.message,
        })
        .unwrap_or_else(|| format!("Request failed with HTTP {}", reply.status));
    Failure::Refused {
        status: reply.status,
        message,
    }
}

pub(super) fn encode(segment: &str) -> String {
    utf8_percent_encode(segment, SEGMENT).to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Client<T = Browser> {
    project: String,
    transport: T,
}

impl Client {
    pub(super) fn browser(project: &str) -> Self {
        Self::new(project, Browser)
    }
}

impl<T: Transport> Client<T> {
    pub(super) fn new(project: &str, transport: T) -> Self {
        Self {
            project: project.to_owned(),
            transport,
        }
    }

    pub(super) fn project(&self) -> &str {
        &self.project
    }

    async fn call<R: DeserializeOwned>(
        &self,
        verb: Verb,
        url: String,
        body: Option<Value>,
    ) -> Result<R, Failure> {
        let reply = self
            .transport
            .send(Call {
                verb,
                url,
                project: self.project.clone(),
                body,
            })
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(refusal(&reply));
        }
        serde_json::from_str(&reply.body).map_err(|error| {
            Failure::Unreadable(format!(
                "Scarlett sent a reply this page can't read: {error}"
            ))
        })
    }

    async fn get<R: DeserializeOwned>(&self, url: String) -> Result<R, Failure> {
        self.call(Verb::Get, url, None).await
    }

    async fn write<R: DeserializeOwned>(
        &self,
        verb: Verb,
        url: String,
        params: &Params,
    ) -> Result<R, Failure> {
        let body =
            serde_json::to_value(params).map_err(|error| Failure::Unreadable(error.to_string()))?;
        self.call(verb, url, Some(body)).await
    }

    fn block_url(id: &str) -> String {
        format!("{BLOCKS}/{}", encode(id))
    }

    pub(super) async fn cms_enabled(&self) -> Result<bool, Failure> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Packages {
            #[serde(default)]
            cms_enabled: bool,
        }
        self.get::<Packages>("/api/system/packages".into())
            .await
            .map(|packages| packages.cms_enabled)
    }

    pub(super) async fn blocks(
        &self,
        page: usize,
        sort: Option<Direction>,
    ) -> Result<PromptPage, Failure> {
        let order = sort
            .map(|direction| {
                format!(
                    "&orderBy%5Bfield%5D=updatedAt&orderBy%5Bdirection%5D={}",
                    direction.order()
                )
            })
            .unwrap_or_default();
        self.get(format!("{BLOCKS}?page={page}&perPage={PER_PAGE}{order}"))
            .await
    }

    pub(super) async fn block(&self, id: &str) -> Result<PromptBlock, Failure> {
        self.get(format!("{}?status=draft", Self::block_url(id)))
            .await
    }

    pub(super) async fn create(&self, params: &Params) -> Result<PromptBlock, Failure> {
        self.write(Verb::Post, BLOCKS.into(), params).await
    }

    pub(super) async fn save(&self, id: &str, params: &Params) -> Result<PromptBlock, Failure> {
        self.write(Verb::Patch, Self::block_url(id), params).await
    }

    pub(super) async fn all_blocks(&self, sort: Option<Direction>) -> Result<PromptPage, Failure> {
        let first = self.blocks(0, sort).await?;
        let total = first.total;
        let mut blocks = first.prompt_blocks;
        if blocks.len() < PER_PAGE {
            return Ok(PromptPage {
                prompt_blocks: blocks,
                total,
            });
        }
        for page in 1.. {
            let result = self.blocks(page, sort).await?;
            let count = result.prompt_blocks.len();
            blocks.extend(result.prompt_blocks);
            if count < PER_PAGE {
                break;
            }
        }
        Ok(PromptPage {
            prompt_blocks: blocks,
            total,
        })
    }

    pub(super) async fn versions(&self, id: &str) -> Result<Vec<Version>, Failure> {
        self.get::<VersionPage>(format!(
            "{}/versions?orderBy%5Bdirection%5D=DESC",
            Self::block_url(id)
        ))
        .await
        .map(|page| page.versions)
    }

    pub(super) async fn version(&self, id: &str, version: &str) -> Result<Version, Failure> {
        self.get(format!(
            "{}/versions/{}",
            Self::block_url(id),
            encode(version)
        ))
        .await
    }

    pub(super) async fn activate(&self, id: &str, version: &str) -> Result<(), Failure> {
        self.call::<Value>(
            Verb::Post,
            format!(
                "{}/versions/{}/activate",
                Self::block_url(id),
                encode(version)
            ),
            None,
        )
        .await
        .map(drop)
    }

    pub(super) async fn publish(&self, id: &str, params: &Params) -> Result<(), Failure> {
        self.save(id, params).await?;
        let newest = self
            .get::<VersionPage>(format!(
                "{}/versions?orderBy%5Bdirection%5D=DESC&perPage=1",
                Self::block_url(id)
            ))
            .await?
            .versions
            .into_iter()
            .next()
            .ok_or(Failure::NothingToPublish)?;
        self.activate(id, &newest.id).await
    }

    pub(super) async fn delete(&self, id: &str) -> Result<(), Failure> {
        self.call::<Value>(Verb::Delete, Self::block_url(id), None)
            .await
            .map(drop)
    }

    pub(super) async fn agents_using(&self, id: &str) -> Result<Vec<Agent>, Failure> {
        let mut users = Vec::new();
        for page in 0.. {
            let reply = self
                .get::<AgentPage>(format!(
                    "/api/stored/agents?page={page}&perPage={AGENTS_PER_PAGE}"
                ))
                .await?;
            users.extend(reply.agents.into_iter().filter(|agent| agent.uses(id)));
            if !reply.has_more {
                break;
            }
        }
        Ok(users)
    }
}
