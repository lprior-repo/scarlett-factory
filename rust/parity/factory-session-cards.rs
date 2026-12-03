//! Session scopes include the holders and their immediate board relationships, in board order.

use std::collections::HashSet;

use serde_json::{Map, Value};

struct Card<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    sessions: &'a Map<String, Value>,
    pull_request: bool,
    head_branch: Option<&'a str>,
    sources: &'a [Value],
}

impl<'a> Card<'a> {
    fn from_wire(card: &'a Value) -> Option<Self> {
        let source = card.get("externalSource")?;
        let work = card.get("workItem")?;
        let sessions = card.get("sessions")?.as_object()?;
        if sessions.values().any(Value::is_null) {
            // A null session can make the original fail when reading its fields.
            return None;
        }
        let pull_request = matches!(
            source.get("integrationId").and_then(Value::as_str),
            Some("github" | "gitlab")
        ) && source.get("type").and_then(Value::as_str) == Some("pull-request");
        let parent = card.get("parentWorkItemId")?.as_str();
        let head_branch = if pull_request && parent.is_none() {
            work.pointer("/metadata/headBranch").and_then(Value::as_str)
        } else {
            None
        };
        Some(Self {
            id: card.get("id")?.as_str()?,
            parent,
            sessions,
            pull_request,
            head_branch,
            sources: work.get("sources")?.as_array()?,
        })
    }

    fn holds(&self, wanted: Option<&HashSet<&str>>) -> bool {
        match wanted {
            None => !self.sessions.is_empty(),
            Some(wanted) => self.sessions.values().any(|session| {
                session
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| wanted.contains(id))
            }),
        }
    }

    fn branches(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.sessions
            .values()
            .filter_map(|session| session.get("branch").and_then(Value::as_str))
    }

    fn closes(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.sources
            .iter()
            .filter(|source| {
                source.get("sourceType").and_then(Value::as_str) == Some("pull-request")
            })
            .filter_map(|source| source.pointer("/metadata/closesWorkItemIds")?.as_array())
            .flatten()
            .filter_map(Value::as_str)
    }
}

pub(super) fn select<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    wanted: Option<&HashSet<&str>>,
) -> Option<Vec<&'a Value>> {
    let cards: Vec<_> = cards.into_iter().collect();
    let board = cards
        .iter()
        .copied()
        .map(Card::from_wire)
        .collect::<Option<Vec<_>>>()?;
    let mut holders = HashSet::new();
    let mut parents_or_closed = HashSet::new();
    let mut authors = HashSet::new();
    let mut unlinked_pull_requests = HashSet::new();
    // Index only actual holders. A card reached in the second pass never expands the selection.
    for card in board.iter().filter(|card| card.holds(wanted)) {
        holders.insert(card.id);
        parents_or_closed.extend(card.parent.into_iter().chain(card.closes()));
        if card.pull_request {
            unlinked_pull_requests.extend(card.head_branch);
        } else {
            authors.extend(card.branches());
        }
    }
    if holders.is_empty() {
        return Some(Vec::new());
    }
    let picked: Vec<_> = board
        .iter()
        .map(|card| {
            holders.contains(card.id)
                || parents_or_closed.contains(card.id)
                || card.parent.is_some_and(|parent| holders.contains(parent))
                || card.closes().any(|closed| holders.contains(closed))
                || card
                    .head_branch
                    .is_some_and(|branch| authors.contains(branch))
                || (!card.pull_request
                    && card
                        .branches()
                        .any(|branch| unlinked_pull_requests.contains(branch)))
        })
        .collect();
    Some(
        cards
            .into_iter()
            .zip(picked)
            .filter_map(|(card, pick)| pick.then_some(card))
            .collect(),
    )
}
