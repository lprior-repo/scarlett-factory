use serde_json::Value;

use crate::slack::connect::{ProjectDirectory, SetDefaultFactory, StoreError};

const ACCESS_DENIED_TEXT: &str = "This private Factory session belongs to another user.";
const ORGANIZATION_MISMATCH_TEXT: &str =
    "This thread belongs to a Factory session in another organization.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountKey {
    pub platform: String,
    pub external_team_id: String,
    pub external_user_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderLink {
    pub user_id: String,
    pub org_id: Option<String>,
    pub default_factory_project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboundMessage {
    pub author_user_id: String,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptCard {
    pub title: &'static str,
    pub text: String,
    pub button: LinkButton,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkButton {
    pub url: String,
    pub label: &'static str,
}

pub trait AccountLinks {
    fn get_account_link(&self, key: &AccountKey) -> Result<Option<SenderLink>, StoreError>;
    fn set_default_factory(&self, update: &SetDefaultFactory) -> Result<bool, StoreError>;
}

pub trait ReplyThread {
    fn platform(&self) -> &str;
    fn is_dm(&self) -> bool;
    fn mention(&self, user_id: &str) -> String;
    fn post_card(&self, card: &PromptCard) -> Result<(), StoreError>;
    fn post_ephemeral_card(
        &self,
        author_user_id: &str,
        card: &PromptCard,
    ) -> Result<(), StoreError>;
    fn post_text(&self, text: &str) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerStatus {
    Ready(RunFactoryKind),
    AccessDenied,
    OrganizationMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFactoryKind {
    None,
    NewThread,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunFactory {
    None,
    Session,
    Routed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderGate {
    Linked { link: SenderLink, key: AccountKey },
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactoryRoute {
    Ungated,
    Resolved { factory_project_id: String },
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRun {
    pub run_factory: RunFactory,
    pub home_factory: Option<String>,
    pub stamps_sender: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    Stop,
    Unlinked,
    Linked(LinkedRun),
}

pub fn raw_team_id(raw: &Value) -> Option<&str> {
    let Value::Object(map) = raw else {
        return None;
    };
    non_empty_str(map.get("team_id"))
        .or_else(|| non_empty_str(map.get("team")))
        .or_else(|| match map.get("team") {
            Some(Value::Object(team)) => non_empty_str(team.get("id")),
            _ => None,
        })
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(text.as_str()),
        _ => None,
    }
}

pub fn web_public_url<'a>(primary: Option<&'a str>, channels: Option<&'a str>) -> Option<&'a str> {
    primary.or(channels).filter(|url| !url.is_empty())
}

fn retry_hint(is_dm: bool) -> &'static str {
    if is_dm {
        "message me again"
    } else {
        "mention me again"
    }
}

fn connect_card<T: ReplyThread>(public_url: &str, thread: &T, mention: Option<&str>) -> PromptCard {
    let greeting = match mention {
        Some(user_id) if !user_id.is_empty() && !thread.is_dm() => {
            format!("{} ", thread.mention(user_id))
        }
        _ => String::new(),
    };
    PromptCard {
        title: "Connect your account",
        text: format!(
            "{greeting}Connect your Slack account to this Factory to use this agent, then {}.",
            retry_hint(thread.is_dm())
        ),
        button: LinkButton {
            url: format!("{public_url}/connect/slack"),
            label: "Connect account",
        },
    }
}

pub fn resolve_linked_sender<T: ReplyThread, L: AccountLinks>(
    thread: &T,
    message: &InboundMessage,
    accounts: &L,
    addressed: bool,
    public_url: Option<&str>,
) -> Result<SenderGate, StoreError> {
    if let Some(team) = raw_team_id(&message.raw) {
        let key = AccountKey {
            platform: thread.platform().to_owned(),
            external_team_id: team.to_owned(),
            external_user_id: message.author_user_id.clone(),
        };
        if let Some(link) = accounts.get_account_link(&key)? {
            return Ok(SenderGate::Linked { link, key });
        }
    }
    if let Some(url) = public_url {
        if addressed {
            let card = connect_card(url, thread, Some(&message.author_user_id));
            thread.post_card(&card)?;
        } else {
            let card = connect_card(url, thread, None);
            thread.post_ephemeral_card(&message.author_user_id, &card)?;
        }
    }
    Ok(SenderGate::Blocked)
}

pub fn resolve_factory_for_link<T: ReplyThread, L: AccountLinks, P: ProjectDirectory>(
    thread: &T,
    link: &SenderLink,
    key: &AccountKey,
    accounts: &L,
    projects: Option<&P>,
    public_url: Option<&str>,
) -> Result<FactoryRoute, StoreError> {
    let Some(projects) = projects else {
        return Ok(FactoryRoute::Ungated);
    };
    let org_id = link.org_id.as_deref().unwrap_or("");
    if let Some(default_id) = link
        .default_factory_project_id
        .as_deref()
        .filter(|id| !id.is_empty())
        && projects.get(org_id, &Value::String(default_id.to_owned()))?
    {
        return Ok(FactoryRoute::Resolved {
            factory_project_id: default_id.to_owned(),
        });
    }
    let factories = if org_id.is_empty() {
        Vec::new()
    } else {
        projects.list_ids(org_id)?
    };
    if let [only] = factories.as_slice() {
        accounts.set_default_factory(&SetDefaultFactory {
            user_id: link.user_id.clone(),
            platform: Value::String(key.platform.clone()),
            external_team_id: Value::String(key.external_team_id.clone()),
            external_user_id: Value::String(key.external_user_id.clone()),
            factory_project_id: Value::String(only.clone()),
        })?;
        return Ok(FactoryRoute::Resolved {
            factory_project_id: only.clone(),
        });
    }
    if let Some(url) = public_url {
        let retry = retry_hint(thread.is_dm());
        let text = if factories.is_empty() {
            format!("Your account has no factory yet. Create one in the web app, then {retry}.")
        } else {
            format!(
                "Your account has several factories. Pick which one Slack sessions should go to, then {retry}."
            )
        };
        thread.post_card(&PromptCard {
            title: "Pick a default factory",
            text,
            button: LinkButton {
                url: format!("{url}/settings/connections"),
                label: "Open settings",
            },
        })?;
    }
    Ok(FactoryRoute::Blocked)
}

fn run_factory(kind: RunFactoryKind, route: &FactoryRoute) -> RunFactory {
    match (kind, route) {
        (RunFactoryKind::Session, _) => RunFactory::Session,
        (RunFactoryKind::NewThread, FactoryRoute::Resolved { factory_project_id }) => {
            RunFactory::Routed(factory_project_id.clone())
        }
        _ => RunFactory::None,
    }
}

pub fn gate_linked<T, F>(
    thread: &T,
    owner: OwnerStatus,
    sender_has_org: bool,
    route: F,
) -> Result<Gate, StoreError>
where
    T: ReplyThread,
    F: FnOnce() -> Result<FactoryRoute, StoreError>,
{
    let kind = match owner {
        OwnerStatus::AccessDenied => {
            thread.post_text(ACCESS_DENIED_TEXT)?;
            return Ok(Gate::Stop);
        }
        OwnerStatus::OrganizationMismatch => {
            thread.post_text(ORGANIZATION_MISMATCH_TEXT)?;
            return Ok(Gate::Stop);
        }
        OwnerStatus::Ready(kind) => kind,
    };
    let route = route()?;
    if route == FactoryRoute::Blocked {
        return Ok(Gate::Stop);
    }
    let (home_factory, stamps_sender) = match &route {
        FactoryRoute::Resolved { factory_project_id } => {
            (Some(factory_project_id.clone()), sender_has_org)
        }
        FactoryRoute::Ungated | FactoryRoute::Blocked => (None, false),
    };
    Ok(Gate::Linked(LinkedRun {
        run_factory: run_factory(kind, &route),
        home_factory,
        stamps_sender,
    }))
}

pub fn gate_dispatch<T, L, P, O>(
    thread: &T,
    message: &InboundMessage,
    accounts: Option<&L>,
    projects: Option<&P>,
    addressed: bool,
    public_url: Option<&str>,
    owner: O,
) -> Result<Gate, StoreError>
where
    T: ReplyThread,
    L: AccountLinks,
    P: ProjectDirectory,
    O: FnOnce(&SenderLink) -> Result<OwnerStatus, StoreError>,
{
    let Some(accounts) = accounts else {
        return Ok(Gate::Unlinked);
    };
    match resolve_linked_sender(thread, message, accounts, addressed, public_url)? {
        SenderGate::Blocked => Ok(Gate::Stop),
        SenderGate::Linked { link, key } => {
            let owner = owner(&link)?;
            let sender_has_org = link.org_id.as_deref().is_some_and(|org| !org.is_empty());
            gate_linked(thread, owner, sender_has_org, || {
                resolve_factory_for_link(thread, &link, &key, accounts, projects, public_url)
            })
        }
    }
}
