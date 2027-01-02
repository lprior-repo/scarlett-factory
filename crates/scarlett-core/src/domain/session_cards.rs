use std::collections::HashSet;

use serde_json::Value;

use super::js_fault::{JsFault, field, keys_len, values_of};

const NO_SOURCES: &[Value] = &[];

struct Card<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    sessions: Option<&'a Value>,
    pull_request: bool,
    head_branch: Option<&'a str>,
    sources: &'a [Value],
}

impl<'a> Card<'a> {
    fn from_wire(card: &'a Value) -> Self {
        let source = card.get("externalSource");
        let work = card.get("workItem");
        let pull_request = matches!(
            source
                .and_then(|source| source.get("integrationId"))
                .and_then(Value::as_str),
            Some("github" | "gitlab")
        ) && source
            .and_then(|source| source.get("type"))
            .and_then(Value::as_str)
            == Some("pull-request");
        let parent = card.get("parentWorkItemId").and_then(Value::as_str);
        let head_branch = if pull_request && parent.is_none() {
            work.and_then(|work| work.pointer("/metadata/headBranch"))
                .and_then(Value::as_str)
        } else {
            None
        };
        Self {
            id: match card.get("id").and_then(Value::as_str) {
                Some(id) => id,
                None => "",
            },
            parent,
            sessions: card.get("sessions"),
            pull_request,
            head_branch,
            sources: work
                .and_then(|work| work.get("sources"))
                .and_then(Value::as_array)
                .map_or(NO_SOURCES, Vec::as_slice),
        }
    }

    fn holds(&self, wanted: Option<&HashSet<&str>>) -> Result<bool, JsFault> {
        match wanted {
            None => Ok(keys_len(self.sessions)? > 0),
            Some(wanted) => {
                for session in values_of(self.sessions)? {
                    let id = field(Some(session), "sessionId")?.and_then(Value::as_str);
                    if id.is_some_and(|id| wanted.contains(id)) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    fn branches(&self) -> Result<Vec<&'a str>, JsFault> {
        let mut branches = Vec::new();
        for session in values_of(self.sessions)? {
            branches.extend(field(Some(session), "branch")?.and_then(Value::as_str));
        }
        Ok(branches)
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

pub fn select<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    wanted: Option<&HashSet<&str>>,
) -> Result<Vec<&'a Value>, JsFault> {
    let cards: Vec<_> = cards.into_iter().collect();
    let board: Vec<Card<'_>> = cards.iter().copied().map(Card::from_wire).collect();
    let branches = board
        .iter()
        .map(|card| {
            if card.pull_request {
                Ok(Vec::new())
            } else {
                card.branches()
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut holders = HashSet::new();
    let mut parents_or_closed = HashSet::new();
    let mut authors = HashSet::new();
    let mut unlinked_pull_requests = HashSet::new();
    for (card, card_branches) in board.iter().zip(&branches) {
        if !card.holds(wanted)? {
            continue;
        }
        holders.insert(card.id);
        parents_or_closed.extend(card.parent.into_iter().chain(card.closes()));
        if card.pull_request {
            unlinked_pull_requests.extend(card.head_branch);
        } else {
            authors.extend(card_branches.iter().copied());
        }
    }
    if holders.is_empty() {
        return Ok(Vec::new());
    }
    let picked: Vec<_> = board
        .iter()
        .zip(&branches)
        .map(|(card, card_branches)| {
            holders.contains(card.id)
                || parents_or_closed.contains(card.id)
                || card.parent.is_some_and(|parent| holders.contains(parent))
                || card.closes().any(|closed| holders.contains(closed))
                || card
                    .head_branch
                    .is_some_and(|branch| authors.contains(branch))
                || (!card.pull_request
                    && card_branches
                        .iter()
                        .any(|branch| unlinked_pull_requests.contains(branch)))
        })
        .collect();
    Ok(cards
        .into_iter()
        .zip(picked)
        .filter_map(|(card, pick)| pick.then_some(card))
        .collect())
}
