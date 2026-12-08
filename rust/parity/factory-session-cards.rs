//! Session scopes include the holders and their immediate board relationships, in board order.

use std::collections::HashSet;

use serde_json::Value;

use super::factory_js_fault::{JsFault, field, keys_len, values_of};

struct Card<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    sessions: &'a Value,
    pull_request: bool,
    head_branch: Option<&'a str>,
    sources: &'a [Value],
}

impl<'a> Card<'a> {
    fn from_wire(card: &'a Value) -> Option<Self> {
        let source = card.get("externalSource")?;
        let work = card.get("workItem")?;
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
            sessions: card.get("sessions")?,
            pull_request,
            head_branch,
            sources: work.get("sources")?.as_array()?,
        })
    }

    /// `holds` in `sessionCards` (`Object.values(card.sessions).some(...)`) or `allSessionCards`
    /// (`Object.keys(card.sessions).length > 0`); both read the sessions as the original does.
    fn holds(&self, wanted: Option<&HashSet<&str>>) -> Result<bool, JsFault> {
        match wanted {
            None => Ok(keys_len(Some(self.sessions))? > 0),
            Some(wanted) => {
                for session in values_of(Some(self.sessions))? {
                    let id = field(Some(session), "sessionId")?.and_then(Value::as_str);
                    if id.is_some_and(|id| wanted.contains(id)) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// `Object.values(card.sessions).map((session) => session.branch)`, which the original reads
    /// for every non-pull-request card before any card is tested.
    fn branches(&self) -> Result<Vec<&'a str>, JsFault> {
        let mut branches = Vec::new();
        for session in values_of(Some(self.sessions))? {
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

pub(super) fn select<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    wanted: Option<&HashSet<&str>>,
) -> Result<Option<Vec<&'a Value>>, JsFault> {
    let cards: Vec<_> = cards.into_iter().collect();
    let Some(board) = cards
        .iter()
        .copied()
        .map(Card::from_wire)
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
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
    // Index only actual holders. A card reached in the second pass never expands the selection.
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
        return Ok(Some(Vec::new()));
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
    Ok(Some(
        cards
            .into_iter()
            .zip(picked)
            .filter_map(|(card, pick)| pick.then_some(card))
            .collect(),
    ))
}
