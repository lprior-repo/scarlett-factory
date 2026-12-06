use serde_json::Value;

#[derive(Default)]
pub(super) struct PersonPicks<'a> {
    teammate: Vec<&'a str>,
    author: Vec<&'a str>,
    assignee: Vec<&'a str>,
    reviewer: Vec<&'a str>,
    worked: Vec<&'a str>,
}

impl<'a> PersonPicks<'a> {
    pub(super) fn add(&mut self, key: &str, value: &'a str) -> Option<()> {
        if !super::valid_picked_value(value) {
            return None;
        }
        let picks = match key {
            "teammate" => &mut self.teammate,
            "author" => &mut self.author,
            "assignee" => &mut self.assignee,
            "reviewer" => &mut self.reviewer,
            "worked" => &mut self.worked,
            _ => return None,
        };
        if picks.len() == 100 {
            return None;
        }
        picks.push(value);
        Some(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.teammate.is_empty()
            && self.author.is_empty()
            && self.assignee.is_empty()
            && self.reviewer.is_empty()
            && self.worked.is_empty()
    }

    pub(super) fn matches(&self, card: &Value) -> bool {
        if self.is_empty() {
            return true;
        }
        let provider = source(card);
        if !matches_field(&self.author, |picked| authored(card, provider, picked))
            || !matches_field(&self.assignee, |picked| assigned(card, provider, picked))
            || !matches_field(&self.reviewer, |picked| reviewer(card, provider, picked))
        {
            return false;
        }
        let (worked, teammate_worked) = worked_matches_fields(card, &self.worked, &self.teammate);
        worked
            && (self.teammate.is_empty()
                || self.teammate.iter().any(|picked| {
                    authored(card, provider, picked)
                        || assigned(card, provider, picked)
                        || reviewer(card, provider, picked)
                })
                || teammate_worked)
    }
}

fn matches_field(picks: &[&str], matches: impl Fn(&str) -> bool) -> bool {
    picks.is_empty() || picks.iter().any(|picked| matches(picked))
}

fn source(card: &Value) -> &'static str {
    match (
        card["externalSource"]["integrationId"].as_str(),
        card["externalSource"]["type"].as_str(),
    ) {
        (Some("github"), Some("dependabot-alert")) => "none",
        (Some("github"), _) => "github",
        (Some("gitlab"), _) => "gitlab",
        (Some("linear"), _) => "linear",
        (Some("jira"), _) => "jira",
        (Some("incidentio"), _) => "incidentio",
        (Some("slack" | "vanta" | "detail"), _) => "none",
        _ => "manual",
    }
}

fn metadata_value<'a>(card: &'a Value, key: &str) -> &'a Value {
    if card["workItem"]["provider"].as_str() == Some("factory") {
        if let Some(value) = card["metadata"].get(key) {
            return value;
        }
    } else if key == "author" {
        return &card["workItem"]["author"];
    }
    &card["workItem"]["metadata"][key]
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(super::super::factory_js_text::is_whitespace)
}

fn metadata_string<'a>(card: &'a Value, key: &str) -> Option<&'a str> {
    metadata_value(card, key)
        .as_str()
        .map(js_trim)
        .filter(|name| !name.is_empty())
}

fn authored(card: &Value, provider: &str, picked: &str) -> bool {
    if provider == "manual" {
        return actor_matches(card["createdBy"].as_str(), picked);
    }
    if provider == "none" {
        return false;
    }
    let creator = if provider == "github" || provider == "gitlab" {
        metadata_string(card, "author")
    } else {
        metadata_string(card, "creator")
            .or_else(|| metadata_string(card, "linearCreator"))
            .or_else(|| metadata_string(card, "author"))
    };
    creator.is_some_and(|name| provider_person_matches(picked, provider, name))
}

fn assigned(card: &Value, provider: &str, picked: &str) -> bool {
    if provider == "manual" || provider == "none" {
        return false;
    }
    if provider == "github" || provider == "gitlab" {
        return metadata_value(card, "assignees")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|name| provider_person_matches(picked, provider, js_trim(name)))
            || metadata_string(card, "assignee")
                .is_some_and(|name| provider_person_matches(picked, provider, name));
    }
    metadata_string(card, "assignee")
        .or_else(|| metadata_string(card, "linearAssignee"))
        .is_some_and(|name| provider_person_matches(picked, provider, name))
}

fn reviewer(card: &Value, provider: &str, picked: &str) -> bool {
    if !matches!(provider, "github" | "gitlab")
        || card["externalSource"]["type"].as_str() != Some("pull-request")
    {
        return false;
    }
    metadata_value(card, "requestedReviewers")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|name| provider_person_matches(picked, provider, js_trim(name)))
}
fn worked_matches_fields(card: &Value, worked: &[&str], teammate: &[&str]) -> (bool, bool) {
    let (mut matched_worked, mut matched_teammate) = (worked.is_empty(), false);
    let teammate_can_match = teammate.iter().any(|picked| picked.starts_with("factory:"));
    if !worked.is_empty() && !worked.iter().any(|picked| picked.starts_with("factory:")) {
        return (false, false);
    }
    if matched_worked && !teammate_can_match {
        return (true, false);
    }
    let actors = std::iter::once(card["createdBy"].as_str())
        .chain(
            card["stageHistory"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|stage| [stage["by"].as_str(), stage["exitedBy"].as_str()]),
        )
        .chain(
            card["sessions"]
                .as_object()
                .into_iter()
                .flat_map(serde_json::Map::values)
                .map(|session| session["startedBy"].as_str()),
        );
    for actor in actors.flatten().filter(|actor| is_human_actor(actor)) {
        matched_worked |= worked
            .iter()
            .any(|picked| picked.strip_prefix("factory:") == Some(actor));
        matched_teammate |= teammate
            .iter()
            .any(|picked| picked.strip_prefix("factory:") == Some(actor));
        if matched_worked && (matched_teammate || !teammate_can_match) {
            break;
        }
    }
    (matched_worked, matched_teammate)
}

fn actor_matches(actor: Option<&str>, picked: &str) -> bool {
    let Some(actor) = actor.filter(|actor| is_human_actor(actor)) else {
        return false;
    };
    picked.strip_prefix("factory:") == Some(actor)
}

fn is_human_actor(actor: &str) -> bool {
    !actor.is_empty()
        && !matches!(
            actor,
            "factory"
                | "system"
                | "automation"
                | "factory-rule-dispatcher"
                | "factory-tool-result-rule"
        )
        && !["agent:", "github:", "factory-project:"]
            .iter()
            .any(|prefix| actor.starts_with(prefix))
}

fn provider_person_matches(picked: &str, provider: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let Some(suffix) = picked
        .strip_prefix(provider)
        .and_then(|id| id.strip_prefix(':'))
    else {
        return false;
    };
    if name.is_ascii() {
        suffix
            .bytes()
            .eq(name.bytes().map(|byte| byte.to_ascii_lowercase()))
    } else {
        suffix == name.to_lowercase()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn picks<'a>(pairs: &[(&str, &'a str)]) -> PersonPicks<'a> {
        pairs
            .iter()
            .fold(PersonPicks::default(), |mut picks, (key, value)| {
                assert!(picks.add(key, value).is_some());
                picks
            })
    }

    #[test]
    fn provider_roles_trim_names_and_only_expose_reviewers_on_pull_requests() {
        let pull = json!({
            "externalSource":{"integrationId":"github","type":"pull-request"},
            "workItem":{"author":"Alice","metadata":{"assignees":[" Bob ",""],"requestedReviewers":[" Carol "]}}
        });
        assert!(picks(&[("author", "github:alice")]).matches(&pull));
        assert!(picks(&[("assignee", "github:bob")]).matches(&pull));
        assert!(!picks(&[("author", "github:Alice")]).matches(&pull));
        assert!(!picks(&[("assignee", "github:")]).matches(&pull));
        assert!(picks(&[("reviewer", "github:carol")]).matches(&pull));
        let issue = json!({
            "externalSource":{"integrationId":"github","type":"issue"},
            "workItem":{"metadata":{"requestedReviewers":["Carol"]}}
        });
        assert!(!picks(&[("reviewer", "github:carol")]).matches(&issue));
    }
    #[test]
    fn provider_aliases_and_unicode_case_folding_follow_source_names() {
        let gitlab = json!({
            "externalSource":{"integrationId":"gitlab","type":"pull-request"},
            "workItem":{"author":"İPEK","metadata":{"requestedReviewers":["Review Me"]}}
        });
        let jira = json!({
            "externalSource":{"integrationId":"jira","type":"issue"},
            "workItem":{"metadata":{"creator":"  Casey  "}}
        });
        assert!(picks(&[("author", "gitlab:i\u{307}pek")]).matches(&gitlab));
        assert!(picks(&[("reviewer", "gitlab:review me")]).matches(&gitlab));
        assert!(picks(&[("author", "jira:casey")]).matches(&jira));
        let dependabot = json!({
            "externalSource":{"integrationId":"github","type":"dependabot-alert"},
            "metadata":{"author":"robot"},
            "createdBy":"person"
        });
        assert!(!picks(&[("author", "github:robot")]).matches(&dependabot));
        assert!(!picks(&[("author", "factory:person")]).matches(&dependabot));
    }

    #[test]
    fn missing_or_blank_provider_names_do_not_match_and_fields_are_conjoined() {
        let card = json!({
            "externalSource":{"integrationId":"linear","type":"issue"},
            "workItem":{"metadata":{"creator":" ","assignee":"Sam"}}
        });
        assert!(!picks(&[("author", "linear:missing")]).matches(&card));
        assert!(picks(&[("assignee", "linear:sam")]).matches(&card));
        assert!(!picks(&[("assignee", "linear:sam"), ("author", "linear:missing")]).matches(&card));
    }

    #[test]
    fn teammate_includes_distinct_human_worked_actors_but_excludes_automation() {
        let card = json!({
            "externalSource":null,
            "createdBy":"factory",
            "stageHistory":[{"by":"alice","exitedBy":"agent:runner"},{"by":"system","exitedBy":"bob"}],
            "sessions":{"s":{"startedBy":"carol"}},
            "workItem":{"provider":"factory","metadata":{}}
        });
        assert!(picks(&[("worked", "factory:alice")]).matches(&card));
        assert!(picks(&[("worked", "factory:bob")]).matches(&card));
        assert!(picks(&[("worked", "factory:carol")]).matches(&card));
        assert!(!picks(&[("worked", "factory:agent:runner")]).matches(&card));
        assert!(picks(&[("teammate", "factory:carol")]).matches(&card));
    }

    #[test]
    fn factory_metadata_overrides_work_item_and_manual_creator_is_author() {
        let manual = json!({
            "externalSource":null,
            "createdBy":"sam",
            "workItem":{"provider":"factory","metadata":{}}
        });
        let sourced_factory_card = json!({
            "externalSource":{"integrationId":"github","type":"issue"},
            "metadata":{"author":"New"},
            "workItem":{"provider":"factory","metadata":{"author":"Old"}}
        });
        assert!(picks(&[("author", "factory:sam")]).matches(&manual));
        let unknown_origin = json!({"externalSource":{"integrationId":"custom"},"createdBy":"sam"});
        assert!(picks(&[("author", "factory:sam")]).matches(&unknown_origin));
        assert!(picks(&[("author", "github:new")]).matches(&sourced_factory_card));
        assert!(!picks(&[("author", "github:old")]).matches(&sourced_factory_card));
    }
}
