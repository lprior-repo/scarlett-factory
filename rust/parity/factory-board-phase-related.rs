//! Related-card projection over the project's full ordered card list.
//!
//! This mirrors `list-related-cards`, `closing-pull-requests`, and the shared
//! `relatedCardIndex` contract. Indices are the list's stable ordering, not board ordering.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

pub(super) struct RelationIndex<'a> {
    cards: &'a [Value],
    by_id: HashMap<&'a str, usize>,
    children: HashMap<&'a str, Vec<usize>>,
    branch_authors: HashMap<&'a str, Vec<usize>>,
    branch_pull_requests: HashMap<&'a str, Vec<usize>>,
    closing_holders: HashMap<&'a str, Vec<usize>>,
    closed_cards: HashMap<&'a str, Vec<usize>>,
    closing_sources: Option<HashMap<&'a str, Vec<&'a Value>>>,
}

impl<'a> RelationIndex<'a> {
    pub(super) fn new(cards: &'a [Value], search: bool) -> Self {
        let by_id = cards
            .iter()
            .enumerate()
            .filter_map(|(index, card)| card["id"].as_str().map(|id| (id, index)))
            .collect::<HashMap<_, _>>();
        let mut index = Self {
            cards,
            by_id,
            children: HashMap::new(),
            branch_authors: HashMap::new(),
            branch_pull_requests: HashMap::new(),
            closing_holders: HashMap::new(),
            closed_cards: HashMap::new(),
            closing_sources: search.then(HashMap::new),
        };
        cards
            .iter()
            .enumerate()
            .for_each(|(position, card)| index.add(card, position));
        index
    }

    /// Related cards in listed-card order, plus the exact unique count.
    /// `limit` applies separately to each listed card before output deduplication.
    pub(super) fn related_cards(&self, listed: &[usize], limit: usize) -> (Vec<usize>, usize) {
        let listed_set = listed.iter().copied().collect::<HashSet<_>>();
        let mut named = HashSet::new();
        let mut every_related = HashSet::new();
        let mut output = Vec::new();
        for &index in listed {
            let mut related = self.for_card(&self.cards[index]);
            related.sort_unstable();
            for (offset, other) in related
                .into_iter()
                .filter(|other| !listed_set.contains(other))
                .enumerate()
            {
                every_related.insert(other);
                if offset < limit && named.insert(other) {
                    output.push(other);
                }
            }
        }
        (output, every_related.len())
    }

    pub(super) fn closing_sources(&self, id: &str) -> &[&'a Value] {
        self.closing_sources
            .as_ref()
            .and_then(|sources| sources.get(id))
            .map_or(&[], Vec::as_slice)
    }

    fn add(&mut self, card: &'a Value, position: usize) {
        if let Some(parent) = card["parentWorkItemId"].as_str() {
            self.children.entry(parent).or_default().push(position);
        }
        if is_pull_request(card) {
            if card["parentWorkItemId"].is_null()
                && let Some(branch) = head_branch(card)
            {
                self.branch_pull_requests
                    .entry(branch)
                    .or_default()
                    .push(position);
            }
        } else {
            session_branches(card).into_iter().for_each(|branch| {
                self.branch_authors
                    .entry(branch)
                    .or_default()
                    .push(position);
            });
        }
        let holder_id = card["id"].as_str();
        card.pointer("/workItem/sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|source| source["sourceType"].as_str() == Some("pull-request"))
            .flat_map(|source| closed_work_item_ids(source).map(move |id| (id, source)))
            .filter_map(|(id, source)| self.by_id.get(id).map(|closed| (id, *closed, source)))
            .filter(|(_, closed, _)| *closed != position)
            .for_each(|(id, closed, source)| {
                self.closing_holders.entry(id).or_default().push(position);
                if let Some(holder_id) = holder_id {
                    self.closed_cards.entry(holder_id).or_default().push(closed);
                }
                if let Some(index) = &mut self.closing_sources {
                    let sources = index.entry(id).or_default();
                    if sources
                        .last()
                        .is_none_or(|last| !std::ptr::eq(*last, source))
                    {
                        sources.push(source);
                    }
                }
            });
    }

    fn for_card(&self, card: &Value) -> Vec<usize> {
        let mut related = HashSet::new();
        let id = card["id"].as_str();
        if let Some(id) = id {
            related.extend(self.children.get(id).into_iter().flatten().copied());
            related.extend(self.closing_holders.get(id).into_iter().flatten().copied());
            related.extend(self.closed_cards.get(id).into_iter().flatten().copied());
        }
        if let Some(parent) = card["parentWorkItemId"].as_str()
            && let Some(position) = self.by_id.get(parent)
        {
            related.insert(*position);
        }
        if is_pull_request(card)
            && card["parentWorkItemId"].is_null()
            && let Some(branch) = head_branch(card)
        {
            related.extend(
                self.branch_authors
                    .get(branch)
                    .into_iter()
                    .flatten()
                    .copied(),
            );
        }
        if !is_pull_request(card) {
            session_branches(card).into_iter().for_each(|branch| {
                related.extend(
                    self.branch_pull_requests
                        .get(branch)
                        .into_iter()
                        .flatten()
                        .copied(),
                );
            });
        }
        if let Some(position) = card["id"].as_str().and_then(|id| self.by_id.get(id)) {
            related.remove(position);
        }
        related.into_iter().collect()
    }
}

fn closed_work_item_ids(source: &Value) -> impl Iterator<Item = &str> {
    source
        .pointer("/metadata/closesWorkItemIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn session_branches(card: &Value) -> HashSet<&str> {
    card.get("sessions")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|sessions| sessions.values())
        .filter_map(|session| session.get("branch").and_then(Value::as_str))
        .collect()
}

fn head_branch(card: &Value) -> Option<&str> {
    card.pointer("/workItem/metadata/headBranch")
        .and_then(Value::as_str)
}

fn is_pull_request(card: &Value) -> bool {
    matches!(
        card.pointer("/externalSource/integrationId")
            .and_then(Value::as_str),
        Some("github")
    ) && card.pointer("/externalSource/type").and_then(Value::as_str) == Some("pull-request")
        || matches!(
            card.pointer("/externalSource/integrationId")
                .and_then(Value::as_str),
            Some("gitlab")
        ) && card.pointer("/externalSource/type").and_then(Value::as_str) == Some("pull-request")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::RelationIndex;

    #[test]
    fn orders_related_by_listed_card_then_full_list_and_limits_each_card() {
        let cards = vec![
            json!({"id":"author", "parentWorkItemId":null, "externalSource":null,
                "sessions":{"one":{"branch":"feature/a"}}}),
            json!({"id":"issue", "parentWorkItemId":null, "externalSource":null,
                "sessions":{"one":{"branch":"feature/a"}}}),
            json!({"id":"pr", "parentWorkItemId":null,
                "externalSource":{"integrationId":"github","type":"pull-request"},
                "workItem":{"metadata":{"headBranch":"feature/a"}}}),
            json!({"id":"child", "parentWorkItemId":"author", "externalSource":null,
                "sessions":{}}),
        ];

        let related = RelationIndex::new(&cards, false);
        assert_eq!(related.related_cards(&[0, 2], 10), (vec![3, 1], 2));
        assert_eq!(related.related_cards(&[2, 0], 10), (vec![1, 3], 2));
        assert_eq!(related.related_cards(&[0], 1), (vec![2], 2));
    }

    #[test]
    fn closing_pull_request_links_both_ways_without_fabricating_ids() {
        let cards = vec![
            json!({"id":"holder", "parentWorkItemId":null, "externalSource":null,
                "workItem":{"sources":[{"sourceType":"pull-request","metadata":{"closesWorkItemIds":["closed","missing"]}}]}}),
            json!({"id":"closed", "parentWorkItemId":null, "externalSource":null}),
            json!({"id":"unrelated", "parentWorkItemId":null, "externalSource":null}),
        ];

        let related = RelationIndex::new(&cards, false);
        assert_eq!(related.related_cards(&[0], 10), (vec![1], 1));
        assert_eq!(related.related_cards(&[1], 10), (vec![0], 1));
        assert_eq!(related.related_cards(&[2], 10), (vec![], 0));
    }

    #[test]
    fn excludes_self_relations() {
        let cards = vec![json!({"id":"self", "parentWorkItemId":"self"})];
        assert_eq!(
            RelationIndex::new(&cards, false).related_cards(&[0], 10),
            (vec![], 0)
        );
    }
}
