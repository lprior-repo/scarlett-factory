//! Native projection of a project's per-phase board view.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_board_phase_related::{RelationIndex, is_pull_request};
use super::factory_board_reads::{self, BoardRead};
use super::factory_boards::valid_board_key;
use super::factory_card_search::CardSearch;
use super::factory_http_snapshot;
use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::factory_work_item_reads::{self, BoardPhaseCards, WorkItemReadError};

pub(super) enum BoardPhasesRead {
    Native(Response),
    ProjectNotFound,
    BoardNotFound,
    InvalidQuery,
    Delegate,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum BoardPhasesError {
    #[error(transparent)]
    Board(#[from] factory_board_reads::BoardCatalogError),
    #[error(transparent)]
    Cards(#[from] WorkItemReadError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error("response serialization: {0}")]
    Response(#[from] std::io::Error),
}

#[derive(Clone, Copy)]
enum Sort {
    Recent,
    RecentMine,
    CreatedNewest,
    CreatedOldest,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FactFilter {
    All,
    None,
    Require(bool),
}

impl FactFilter {
    fn accepts(self, fact: impl FnOnce() -> bool) -> bool {
        match self {
            Self::All => true,
            Self::None => false,
            Self::Require(expected) => expected == fact(),
        }
    }
}

#[derive(Default)]
struct FactPicks {
    count: u8,
    yes: bool,
    no: bool,
}

impl FactPicks {
    fn add(&mut self, value: &str, yes: &str, no: &str) -> Option<()> {
        if self.count == 100 || !valid_picked_value(value) {
            return None;
        }
        self.count += 1;
        self.yes |= value == yes;
        self.no |= value == no;
        Some(())
    }

    fn filter(self) -> FactFilter {
        match (self.yes, self.no, self.count) {
            (true, true, _) | (false, false, 0) => FactFilter::All,
            (false, false, _) => FactFilter::None,
            (yes, _, _) => FactFilter::Require(yes),
        }
    }
}

struct View<'a> {
    sort: Sort,
    limit: usize,
    windows: HashMap<&'a str, usize>,
    item: Option<&'a str>,
    search: Option<&'a str>,
    labels: Vec<&'a str>,
    sources: Vec<&'a str>,
    linear_projects: Vec<&'a str>,
    pull_requests: FactFilter,
    trust: FactFilter,
    cards: bool,
    delegate: bool,
}
pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
    user_id: &str,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    headers: &HeaderMap,
) -> Result<BoardPhasesRead, BoardPhasesError> {
    if !is_uuid(project_id) || !project_exists(pool, org_id, project_id).await? {
        return Ok(BoardPhasesRead::ProjectNotFound);
    }
    if !valid_board_key(board_key) {
        return Ok(BoardPhasesRead::BoardNotFound);
    }
    let Some(view) = parse_view(query) else {
        return Ok(BoardPhasesRead::InvalidQuery);
    };
    if view.delegate {
        return Ok(BoardPhasesRead::Delegate);
    }
    match factory_board_reads::get(pool, org_id, project_id, Some(board_key)).await? {
        BoardRead::ProjectNotFound => Ok(BoardPhasesRead::ProjectNotFound),
        BoardRead::BoardNotFound(_) => Ok(BoardPhasesRead::BoardNotFound),
        BoardRead::Delegate(_) => Ok(BoardPhasesRead::Delegate),
        BoardRead::Native(body) => {
            let mut phases = body
                .pointer("/board/phases")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(phase_key).collect::<Vec<_>>());
            if let Some(keys) = phases.as_mut() {
                keys.sort_by(
                    |left, right| match (array_index(left), array_index(right)) {
                        (Some(a), Some(b)) => a.cmp(&b),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    },
                );
            }
            let Some(phases) = phases.filter(|phases| !phases.is_empty()) else {
                return Ok(BoardPhasesRead::Delegate);
            };
            let cards =
                match factory_work_item_reads::cards_for_board_phases(pool, org_id, project_id)
                    .await?
                {
                    BoardPhaseCards::Cards(cards) => cards,
                    BoardPhaseCards::ProjectNotFound => {
                        return Ok(BoardPhasesRead::ProjectNotFound);
                    }
                    BoardPhaseCards::Delegate => return Ok(BoardPhasesRead::Delegate),
                };
            Ok(BoardPhasesRead::Native(
                snapshot(&cards, board_key, &phases, &view, user_id).respond(headers)?,
            ))
        }
    }
}

fn phase_key(value: &Value) -> Option<String> {
    value.get("key")?.as_str().map(str::to_owned)
}

fn parse_view<'a>(query: &'a [(Cow<'_, str>, Cow<'_, str>)]) -> Option<View<'a>> {
    let mut sort = None;
    let mut limit = None;
    let mut item = None;
    let mut windows = Vec::new();
    let mut unsupported = false;
    let mut q = None;
    let mut labels = Vec::new();
    let mut sources = Vec::new();
    let mut linear_projects = Vec::new();
    let mut pull_requests = FactPicks::default();
    let mut trust = FactPicks::default();
    let mut cards_seen = false;
    for (key, value) in query {
        let key = key.as_ref();
        let value = value.as_ref();
        match key {
            "sort" => {
                sort.get_or_insert(value);
                continue;
            }
            "limit" => {
                limit.get_or_insert(value);
                continue;
            }
            "item" => {
                item.get_or_insert(value);
                continue;
            }
            "window" => {
                windows.push(parse_window(value)?);
                if windows.len() > 64 {
                    return None;
                }
                continue;
            }
            "cards" => {
                if !cards_seen {
                    if value != "true" {
                        return None;
                    }
                    cards_seen = true;
                }
                continue;
            }
            "q" => {
                if q.is_none() {
                    if value.chars().take(201).count() > 200 {
                        return None;
                    }
                    q = Some(value);
                }
                continue;
            }
            "label" | "source" | "linearProject" => {
                let picked = match key {
                    "label" => &mut labels,
                    "source" => &mut sources,
                    _ => &mut linear_projects,
                };
                if picked.len() == 100 || !valid_picked_value(value) {
                    return None;
                }
                picked.push(value);
                continue;
            }
            "pullRequest" => pull_requests.add(value, "with", "without")?,
            "trust" => trust.add(value, "trusted", "untrusted")?,
            "teammate" | "author" | "assignee" | "reviewer" | "worked" => {
                if !valid_picked_values(query, key) {
                    return None;
                }
                unsupported = true;
                continue;
            }
            _ => {}
        }
    }
    let sort = match sort {
        None | Some("recent") => Sort::Recent,
        Some("recent-mine") => Sort::RecentMine,
        Some("created-newest") => Sort::CreatedNewest,
        Some("created-oldest") => Sort::CreatedOldest,
        Some(_) => return None,
    };
    let item = match item {
        Some(value) if is_uuid(value) => Some(value),
        Some(_) => return None,
        None => None,
    };
    let window_keys = windows
        .iter()
        .map(|(phase, _)| *phase)
        .collect::<HashSet<_>>();
    if window_keys.len() != windows.len() {
        return None;
    }
    let windows = windows.into_iter().collect::<HashMap<_, _>>();
    Some(View {
        sort,
        limit: phase_limit(limit),
        windows,
        item,
        search: q,
        labels,
        sources,
        linear_projects,
        pull_requests: pull_requests.filter(),
        trust: trust.filter(),
        cards: cards_seen,
        delegate: unsupported,
    })
}

fn valid_picked_values(query: &[(Cow<'_, str>, Cow<'_, str>)], key: &str) -> bool {
    let values = query.iter().filter(|(candidate, _)| candidate == key);
    let count = values.clone().count();
    count <= 100
        && values
            .into_iter()
            .all(|(_, value)| valid_picked_value(value))
}
fn valid_picked_value(value: &str) -> bool {
    !value.is_empty() && value.chars().take(513).count() <= 512
}

fn card_matches_labels(card: &Value, picked: &[&str]) -> bool {
    if picked.is_empty() {
        return true;
    }
    let work_item = &card["workItem"];
    let labels = if work_item["provider"].as_str() == Some("factory") {
        source_metadata(card, "labels").as_array()
    } else {
        work_item["labels"].as_array()
    };
    let Some(labels) = labels else {
        return false;
    };
    picked.iter().all(|picked| {
        labels
            .iter()
            .filter_map(Value::as_str)
            .any(|label| label == *picked)
    })
}

fn source_metadata<'a>(card: &'a Value, key: &str) -> &'a Value {
    let item = &card["workItem"];
    if item["provider"].as_str() == Some("factory")
        && let Some(value) = card["metadata"].get(key)
    {
        return value;
    }
    &item["metadata"][key]
}

fn card_matches_source(
    card: &Value,
    relations: Option<&RelationIndex<'_>>,
    picked_sources: &[&str],
    picked_projects: &[&str],
) -> bool {
    if picked_sources.is_empty() && picked_projects.is_empty() {
        return true;
    }
    let source = card_board_source(card);
    let accepted = if picked_sources.is_empty() {
        picked_projects.is_empty() || source == "linear"
    } else {
        picked_sources.contains(&source)
            || (picked_sources.contains(&"pull-request") && card_has_pull_request(card, relations))
    };
    if !accepted || source != "linear" || picked_projects.is_empty() {
        return accepted;
    }
    source_metadata(card, "linearProjectId")
        .as_str()
        .is_some_and(|project| picked_projects.contains(&project))
}

fn card_board_source(card: &Value) -> &str {
    // The shipped provider source names collapse to these board filter names,
    // including incidentio-follow-up and Slack's board-only slack-thread.
    match card["externalSource"]["integrationId"].as_str() {
        Some(
            source @ ("github" | "gitlab" | "linear" | "jira" | "incidentio" | "vanta" | "detail"
            | "slack"),
        ) => source,
        _ => "manual",
    }
}

fn card_has_pull_request(card: &Value, relations: Option<&RelationIndex<'_>>) -> bool {
    is_pull_request(card)
        || card["workItem"]["sources"]
            .as_array()
            .is_some_and(|sources| {
                sources
                    .iter()
                    .any(|source| source["sourceType"].as_str() == Some("pull-request"))
            })
        || relations
            .zip(card["id"].as_str())
            .is_some_and(|(index, id)| index.has_closing_pull_request(id))
}
fn card_is_trusted(card: &Value) -> bool {
    let source = &card["externalSource"];
    let checks_author_stamp = match source["integrationId"].as_str() {
        Some("gitlab") => true,
        Some("github") => source["type"].as_str() != Some("dependabot-alert"),
        _ => false,
    };
    !checks_author_stamp
        || card["metadata"]["authorTrusted"].as_bool() == Some(true)
        || card["metadata"]["factoryAuthored"].as_bool() == Some(true)
}

fn parse_window(value: &str) -> Option<(&str, usize)> {
    let (phase, count) = value.rsplit_once(':')?;
    let bytes = phase.as_bytes();
    let valid_key = !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if !valid_key
        || count.is_empty()
        || count.len() > 6
        || count.starts_with('0')
        || !count.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((phase, count.parse().ok()?))
}

fn phase_limit(value: Option<&str>) -> usize {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return 50;
    };
    let text = value.trim_start_matches(is_whitespace);
    let digits = text.strip_prefix(['+', '-']).map_or(text, |rest| rest);
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    let prefix = &text[..text.len() - digits.len() + count];
    match prefix.parse::<f64>() {
        Ok(parsed) if parsed.is_finite() => parsed.clamp(1.0, 200.0) as usize,
        _ => 50,
    }
}

fn snapshot(
    cards: &[Value],
    board: &str,
    phases: &[String],
    view: &View<'_>,
    user_id: &str,
) -> factory_http_snapshot::Snapshot {
    let board_indices = cards
        .iter()
        .enumerate()
        .filter_map(|(index, card)| {
            (card["board"].as_str().unwrap_or("work") == board).then_some(index)
        })
        .collect::<Vec<_>>();
    let search = view
        .search
        .filter(|query| !query.chars().all(is_whitespace))
        .map(CardSearch::new);
    let relations =
        (!board_indices.is_empty()).then(|| RelationIndex::new(cards, search.is_some()));
    let matched;
    let matching_indices =
        if view.pull_requests == FactFilter::None || view.trust == FactFilter::None {
            &[][..]
        } else if search.is_some()
            || !view.labels.is_empty()
            || !view.sources.is_empty()
            || !view.linear_projects.is_empty()
            || view.pull_requests != FactFilter::All
            || view.trust != FactFilter::All
        {
            matched = board_indices
                .iter()
                .copied()
                .filter(|index| {
                    let card = &cards[*index];
                    card_matches_labels(card, &view.labels)
                        && card_matches_source(
                            card,
                            relations.as_ref(),
                            &view.sources,
                            &view.linear_projects,
                        )
                        && view
                            .pull_requests
                            .accepts(|| card_has_pull_request(card, relations.as_ref()))
                        && view.trust.accepts(|| card_is_trusted(card))
                        && search.as_ref().is_none_or(|search| {
                            let sources = relations
                                .as_ref()
                                .zip(card["id"].as_str())
                                .map_or(&[][..], |(relations, id)| relations.closing_sources(id));
                            search.matches_with_closing_sources(card, sources)
                        })
                })
                .collect::<Vec<_>>();
            &matched
        } else {
            &board_indices
        };
    let item = view.item.and_then(|id| {
        board_indices
            .iter()
            .copied()
            .find(|&index| cards[index]["id"].as_str() == Some(id))
    });
    let mut versions = vec![None; cards.len()];
    let mut stamp = |index: usize| {
        let card = &cards[index];
        let version = versions[index].get_or_insert_with(|| card_version(card));
        json!({"id": card["id"], "version": version})
    };
    let mut listed = Vec::new();
    let mut seen = HashSet::new();
    let mut places = Vec::new();
    let mut phase_values = Vec::with_capacity(phases.len());
    for (phase_index, phase) in phases.iter().enumerate() {
        let entries = phase_entries(
            cards,
            matching_indices,
            phases,
            phase_index,
            view.sort,
            user_id,
        );
        let limit = view
            .windows
            .get(phase.as_str())
            .copied()
            .unwrap_or(view.limit);
        if let Some(item) = item
            && let Some(position) = entries.iter().position(|entry| entry.index == item)
        {
            places.push(json!({"phase": phase, "position": position}));
        }
        let phase_cards = entries
            .iter()
            .take(limit)
            .map(|entry| {
                if seen.insert(entry.index) {
                    listed.push(entry.index);
                }
                stamp(entry.index)
            })
            .collect::<Vec<_>>();
        phase_values.push(json!({"phase": phase, "total": entries.len(), "cards": phase_cards}));
    }
    let mut body = Map::new();
    body.insert("phases".into(), Value::Array(phase_values));
    if let Some(index) = item {
        if seen.insert(index) {
            listed.push(index);
        }
        let mut item = stamp(index);
        item["places"] = Value::Array(places);
        body.insert("item".into(), item);
    }
    let (related, related_total) = relations.map_or_else(
        || (Vec::new(), 0),
        |relations| relations.related_cards(&listed, view.limit),
    );
    let related_stamps = related.iter().map(|&index| stamp(index)).collect();
    body.insert("related".into(), Value::Array(related_stamps));
    body.insert("relatedTotal".into(), json!(related_total));
    body.insert("boardTotal".into(), json!(board_indices.len()));
    body.insert("matchingTotal".into(), json!(matching_indices.len()));
    let mut names = String::new();
    factory_http_snapshot::write_js_object(&body, &mut names);
    if !view.cards {
        return factory_http_snapshot::hashed_snapshot(names);
    }
    let bodies = listed
        .into_iter()
        .chain(related)
        .map(|index| {
            let mut card = cards[index].clone();
            card["version"] = json!(versions[index]);
            card
        })
        .collect();
    body.insert("workItems".into(), Value::Array(bodies));
    let mut serialized = String::new();
    factory_http_snapshot::write_js_object(&body, &mut serialized);
    factory_http_snapshot::named_snapshot(serialized, &names)
}

fn card_is_in_phase(card: &Value, phases: &[String], phase_index: usize) -> bool {
    let Some(stages) = card["stages"].as_array() else {
        return phase_index == 0;
    };
    if stages.iter().any(|stage| stage == &phases[phase_index]) {
        return true;
    }
    phase_index == 0
        && !phases[1..]
            .iter()
            .any(|phase| stages.iter().any(|stage| stage == phase))
}

struct Entry<'a> {
    index: usize,
    at: &'a str,
    mine: bool,
}

fn phase_entries<'a>(
    cards: &'a [Value],
    board_indices: &[usize],
    phases: &[String],
    phase_index: usize,
    sort: Sort,
    user_id: &str,
) -> Vec<Entry<'a>> {
    let phase = &phases[phase_index];
    let mut entries = board_indices
        .iter()
        .copied()
        .filter_map(|index| {
            let card = &cards[index];
            if !card_is_in_phase(card, phases, phase_index) {
                return None;
            }
            let created = card["createdAt"].as_str().unwrap_or_default();
            let (at, mine) = match sort {
                Sort::Recent | Sort::RecentMine => {
                    let latest = latest_entry(card, phase);
                    (
                        latest
                            .and_then(|entry| entry["enteredAt"].as_str())
                            .unwrap_or(created),
                        matches!(sort, Sort::RecentMine)
                            && latest.and_then(|entry| entry["by"].as_str()) == Some(user_id),
                    )
                }
                Sort::CreatedOldest | Sort::CreatedNewest => (created, false),
            };
            Some(Entry { index, at, mine })
        })
        .collect::<Vec<_>>();
    entries.sort_unstable_by(|left, right| {
        let time = match sort {
            Sort::CreatedOldest => left.at.cmp(right.at),
            _ => right.at.cmp(left.at),
        };
        right.mine.cmp(&left.mine).then(time).then_with(|| {
            cards[right.index]["id"]
                .as_str()
                .cmp(&cards[left.index]["id"].as_str())
        })
    });
    entries
}

fn latest_entry<'a>(card: &'a Value, phase: &str) -> Option<&'a Value> {
    card["stageHistory"]
        .as_array()?
        .iter()
        .filter(|entry| entry["stage"].as_str() == Some(phase))
        .filter_map(|entry| entry["enteredAt"].as_str().map(|at| (at, entry)))
        .fold(None, |latest, candidate| {
            if latest.is_none_or(|old: (&str, &Value)| candidate.0 > old.0) {
                Some(candidate)
            } else {
                latest
            }
        })
        .map(|(_, entry)| entry)
}

fn card_version(card: &Value) -> String {
    let mut serialized = String::new();
    factory_http_snapshot::write_js_value(card, &mut serialized);
    factory_http_snapshot::digest(serialized.as_bytes())
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    let value = key.parse::<u32>().ok()?;
    (value != u32::MAX && value.to_string() == key).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query<'a>(pairs: &'a [(&'a str, &'a str)]) -> Vec<(Cow<'a, str>, Cow<'a, str>)> {
        pairs
            .iter()
            .map(|(key, value)| (Cow::Borrowed(*key), Cow::Borrowed(*value)))
            .collect()
    }

    #[test]
    fn search_uses_first_q_and_keeps_person_filter_delegated() {
        let pairs = query(&[("q", "first"), ("q", "ignored"), ("teammate", "trusted")]);
        let view = parse_view(&pairs);
        let Some(view) = view else {
            panic!("valid search query was rejected");
        };
        assert_eq!(view.search, Some("first"));
        assert!(view.delegate);
    }

    #[test]
    fn search_limit_matches_schema_code_point_length() {
        let accepted = "😀".repeat(200);
        let rejected = "😀".repeat(201);
        assert!(parse_view(&query(&[("q", &accepted)])).is_some());
        assert!(parse_view(&query(&[("q", &rejected)])).is_none());
    }

    #[test]
    fn picked_labels_are_native_case_sensitive_and_and_combined() {
        let pairs = query(&[("label", "Bug"), ("label", "café"), ("q", "todo")]);
        let parsed = parse_view(&pairs);
        let Some(view) = parsed else {
            panic!("valid label and search query was rejected");
        };
        assert_eq!(view.labels, ["Bug", "café"]);
        assert!(!view.delegate);
        let card = json!({
            "workItem": {"provider":"github", "labels":["Bug","café"]},
            "metadata": {"labels":["unrelated"]}
        });
        assert!(card_matches_labels(&card, &view.labels));
        assert!(!card_matches_labels(&card, &["bug"]));
        assert!(!card_matches_labels(&card, &["Bug", "Urgent"]));
    }

    #[test]
    fn person_filters_remain_delegated_while_phase_picks_are_native() {
        let pairs = query(&[
            ("label", "Bug"),
            ("pullRequest", "with"),
            ("trust", "trusted"),
            ("teammate", "lewis"),
        ]);
        let view = parse_view(&pairs);
        let Some(view) = view else {
            panic!("valid mixed filter query was rejected");
        };
        assert!(view.delegate);
        assert_eq!(view.pull_requests, FactFilter::Require(true));
        assert_eq!(view.trust, FactFilter::Require(true));
        let supported = query(&[("pullRequest", "unknown"), ("trust", "unknown")]);
        assert!(parse_view(&supported).is_some_and(|view| !view.delegate));
    }

    #[test]
    fn pull_request_picks_use_link_index_and_or_exact_values() {
        let cards = [
            json!({
                "id":"issue", "externalSource":{"integrationId":"github","type":"issue"},
                "workItem":{"sources":[]}
            }),
            json!({
                "id":"pr-holder", "externalSource":{"integrationId":"github","type":"issue"},
                "workItem":{"sources":[{"sourceType":"pull-request","metadata":{"closesWorkItemIds":["issue"]}}]}
            }),
            json!({
                "id":"no-pr", "externalSource":null, "workItem":{"sources":[]}
            }),
        ];
        let relations = RelationIndex::new(&cards, false);
        let keeps = |card: &Value, values: &[&str]| {
            let pairs = values
                .iter()
                .map(|value| ("pullRequest", *value))
                .collect::<Vec<_>>();
            parse_view(&query(&pairs)).is_some_and(|view| {
                view.pull_requests
                    .accepts(|| card_has_pull_request(card, Some(&relations)))
            })
        };
        assert!(keeps(&cards[0], &["with"]));
        assert!(keeps(&cards[1], &["with"]));
        assert!(keeps(&cards[2], &["without"]));
        assert!(!keeps(&cards[2], &["with"]));
        assert!(!keeps(&cards[0], &["unknown"]));
        assert!(keeps(&cards[0], &["unknown", "with"]));
        assert!(cards.iter().all(|card| keeps(card, &["with", "without"])));
        assert!(keeps(&cards[0], &[]));
    }

    #[test]
    fn trust_uses_only_true_outer_stamps_for_classified_sources() {
        let true_author = json!({
            "externalSource":{"integrationId":"github","type":"issue"},
            "metadata":{"authorTrusted":true}
        });
        let false_author = json!({
            "externalSource":{"integrationId":"github","type":"issue"},
            "metadata":{"authorTrusted":false}
        });
        let github_pull_request = json!({
            "externalSource":{"integrationId":"github","type":"pull-request"},
            "metadata":{}
        });
        let factory_authored = json!({
            "externalSource":{"integrationId":"gitlab","type":"pull-request"},
            "metadata":{"factoryAuthored":true}
        });
        let missing_stamp = json!({
            "externalSource":{"integrationId":"gitlab","type":"issue"},
            "metadata":{}
        });
        let gitlab_other_type = json!({
            "externalSource":{"integrationId":"gitlab","type":"custom"},
            "metadata":{}
        });
        let github_other_type = json!({
            "externalSource":{"integrationId":"github","type":"custom"},
            "metadata":{"authorTrusted":"true"}
        });
        let dependabot = json!({
            "externalSource":{"integrationId":"github","type":"dependabot-alert"},
            "metadata":{"authorTrusted":false}
        });
        let other = json!({"externalSource":{"integrationId":"jira","type":"issue"}});
        let unclassified = json!({"externalSource":{"integrationId":"unknown","type":"issue"}});
        assert!(card_is_trusted(&true_author));
        assert!(!card_is_trusted(&false_author));
        assert!(!card_is_trusted(&github_pull_request));
        assert!(card_is_trusted(&factory_authored));
        assert!(!card_is_trusted(&missing_stamp));
        assert!(!card_is_trusted(&gitlab_other_type));
        assert!(!card_is_trusted(&github_other_type));
        assert!(card_is_trusted(&dependabot));
        assert!(card_is_trusted(&other));
        assert!(card_is_trusted(&unclassified));
        let keeps = |card: &Value, values: &[&str]| {
            let pairs = values
                .iter()
                .map(|value| ("trust", *value))
                .collect::<Vec<_>>();
            parse_view(&query(&pairs))
                .is_some_and(|view| view.trust.accepts(|| card_is_trusted(card)))
        };
        assert!(keeps(&true_author, &["trusted"]));
        assert!(keeps(&missing_stamp, &["untrusted"]));
        assert!(!keeps(&true_author, &["unknown"]));
        assert!(keeps(&true_author, &["unknown", "trusted"]));
        assert!(keeps(&missing_stamp, &["trusted", "untrusted"]));
        assert!(keeps(&missing_stamp, &[]));
    }

    #[test]
    fn source_and_linear_project_filters_use_card_facts() {
        let cards = [
            json!({
                "id":"linear-alpha", "externalSource":{"integrationId":"linear","type":"issue"},
                "workItem":{"metadata":{"linearProjectId":"alpha"},"sources":[]}
            }),
            json!({
                "id":"linear-beta", "externalSource":{"integrationId":"linear","type":"issue"},
                "workItem":{"metadata":{"linearProjectId":"beta"},"sources":[]}
            }),
            json!({
                "id":"manual-pr", "externalSource":null,
                "workItem":{"metadata":{},"sources":[]}
            }),
            json!({
                "id":"pull-holder", "externalSource":{"integrationId":"github","type":"issue"},
                "workItem":{"metadata":{},"sources":[
                    {"sourceType":"pull-request","metadata":{"closesWorkItemIds":["manual-pr"]}}
                ]}
            }),
        ];
        let relations = RelationIndex::new(&cards, false);
        assert!(card_matches_source(&cards[0], None, &[], &["alpha"]));
        assert!(!card_matches_source(&cards[1], None, &[], &["alpha"]));
        assert!(!card_matches_source(
            &cards[1],
            None,
            &["linear", "github"],
            &["alpha"]
        ));
        assert!(card_matches_source(
            &cards[0],
            None,
            &["linear", "github"],
            &["alpha"]
        ));
        let github = json!({
            "id":"github-issue", "externalSource":{"integrationId":"github","type":"issue"},
            "workItem":{"metadata":{},"sources":[]}
        });
        assert!(card_matches_source(
            &github,
            Some(&relations),
            &["linear", "github"],
            &["alpha"]
        ));
        assert!(!card_matches_source(
            &github,
            Some(&relations),
            &["pull-request"],
            &[]
        ));
        assert!(!card_matches_source(
            &cards[2],
            Some(&relations),
            &["linear"],
            &[]
        ));
        assert!(card_matches_source(
            &cards[2],
            Some(&relations),
            &["pull-request"],
            &[]
        ));
        assert!(!card_matches_source(
            &cards[2],
            Some(&relations),
            &["unknown"],
            &[]
        ));
    }

    #[test]
    fn board_sources_keep_incidentio_and_slack_filters() {
        for (integration, kind) in [("incidentio", "issue"), ("slack", "slack-thread")] {
            let card = json!({"externalSource":{"integrationId":integration,"type":kind}});
            assert!(card_matches_source(&card, None, &[integration], &[]));
            assert!(!card_matches_source(&card, None, &["manual"], &[]));
        }
    }
}
