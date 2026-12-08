//! The GitHub-side facts a rule evaluation needs, read from a delivery the way
//! `integrations/github/rules.js` reads them: the ingress identity, the reference, the author,
//! and the actor.

use serde_json::{Value, json};

use crate::js::js_number_string;

/// An `issues` delivery's facts for rule evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueContext {
    pub ingress_identity: String,
    pub reference: String,
    pub url: String,
    /// The activity signal's author: the actor's login.
    pub author: String,
    pub actor: Actor,
}

/// The actor a rule evaluation records, as `githubActor` builds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Actor {
    pub login: String,
    pub trusted: bool,
    pub factory_authored: bool,
    pub human: bool,
}

impl Actor {
    pub fn to_json(&self) -> Value {
        json!({
            "type": "github",
            "login": self.login,
            "trusted": self.trusted,
            "factoryAuthored": self.factory_authored,
            "human": self.human,
        })
    }
}

/// Collaborator permissions that make an actor trusted for rule evaluation (`TRUSTED_PERMISSIONS`
/// in `integrations/github/rules.js`). Narrower than the sender gate's set: `maintain` does not
/// count here.
pub const TRUSTED_PERMISSIONS: [&str; 2] = ["write", "admin"];

/// Whether a collaborator permission level makes the actor trusted. A failed or absent lookup
/// (`None`) is untrusted, as `trustedCollaborator(...).catch(() => false)` does in the JS.
pub fn is_trusted_permission(permission: Option<&str>) -> bool {
    permission.is_some_and(|level| TRUSTED_PERMISSIONS.contains(&level))
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn object<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|found| found.is_object())
}

/// Reads an `issues` delivery. `None` when a field the JS reads unconditionally is absent.
///
/// The adapter supplies the two actor facts it looks up: `actor_trusted` (the collaborator
/// lookup) and `factory_authored` (the factory app login check, `isFactoryGithubLogin`).
pub fn issue_context(
    delivery_id: &str,
    payload: &Value,
    actor_trusted: bool,
    factory_authored: bool,
) -> Option<IssueContext> {
    let installation = object(payload, "installation")?;
    let installation_id = installation.get("id")?.as_f64()?;
    let repository = object(payload, "repository")?;
    let repository_full_name = text(repository, "full_name")?;
    let issue = object(payload, "issue")?;
    let issue_number = issue.get("number")?.as_f64()?;
    let sender = object(payload, "sender")?;
    let login = text(sender, "login")?;

    Some(IssueContext {
        ingress_identity: format!("{}:{delivery_id}", js_number_string(installation_id)),
        reference: format!("{repository_full_name}#{}", js_number_string(issue_number)),
        url: text(issue, "html_url").unwrap_or("").to_owned(),
        author: login.to_owned(),
        actor: Actor {
            login: login.to_owned(),
            trusted: actor_trusted,
            factory_authored,
            human: text(sender, "type") == Some("User"),
        },
    })
}
