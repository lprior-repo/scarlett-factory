//! Pure port of `routes/work-item-starters.js` over normalized wire cards.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::OnceLock;

use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::factory_attention_cursor::iso_millis;
use super::factory_decision_query::date_millis;

#[derive(Clone, Copy)]
pub(super) struct Phase<'a> {
    pub(super) key: &'a str,
    pub(super) kind: &'a str,
    pub(super) role: Option<&'a str>,
    pub(super) next: &'a [&'a str],
}

#[derive(Clone, Copy)]
pub(super) struct Board<'a> {
    pub(super) key: &'a str,
    pub(super) initial: &'a str,
    pub(super) phases: &'a [Phase<'a>],
    pub(super) triage: Option<&'a str>,
    pub(super) build: Option<&'a str>,
}

const REVIEW_HORIZON_MS: i64 = 2_592_000_000;
const GITHUB_TYPE_LABELS: [&str; 9] = [
    "bug",
    "documentation",
    "duplicate",
    "enhancement",
    "good first issue",
    "help wanted",
    "invalid",
    "question",
    "wontfix",
];

/// Counts the cards each starter would act on. Unsupported card fields or unavailable ICU data
/// return `None`, allowing the route to delegate rather than guess.
pub(super) fn count(
    board: Board<'_>,
    cards: &[Value],
    failed_cards: &HashSet<String>,
    now_ms: i64,
) -> Option<Value> {
    let collation = collation()?;
    let first_phase = board.phases.first().map(|phase| phase.key)?;
    let working: Vec<_> = board
        .phases
        .iter()
        .filter(|phase| phase.kind == "working")
        .collect();
    let triage_context = board
        .triage
        .and_then(|phase| board.phases.iter().find(|candidate| candidate.key == phase))
        .and_then(|phase| phase.role);
    let build_role = board
        .build
        .and_then(|phase| board.phases.iter().find(|candidate| candidate.key == phase))
        .and_then(|phase| phase.role);
    let plan_phase = board.build.and_then(|build| {
        working.iter().find_map(|phase| {
            (phase.key != build && phase.role == build_role && phase.next.contains(&build))
                .then_some(phase.key)
        })
    });
    let mut failed = 0_u64;
    let mut changes_requested = 0_u64;
    let mut review = 0_u64;
    let mut undecided = 0_u64;
    let mut untriaged = 0_u64;
    let mut unplanned_bugs = 0_u64;
    let mut stale = 0_u64;
    let mut oldest_opened_at = None;
    let mut areas = IndexMap::<&str, u64>::new();

    for card in cards {
        let fields = card.as_object()?;
        let id = fields.get("id")?.as_str()?;
        let mut finished = false;
        let mut resting = false;
        let mut known_stage = false;
        let mut in_triage = false;
        for stage in fields.get("stages")?.as_array()? {
            let stage = stage.as_str()?;
            resting |= stage == board.initial;
            in_triage |= Some(stage) == board.triage;
            if let Some(phase) = board.phases.iter().find(|phase| phase.key == stage) {
                known_stage = true;
                finished |= phase.kind == "terminal";
            }
        }
        if failed_cards.contains(id) && !finished {
            failed += 1;
        }
        if board_for_work_item(fields.get("board"))? != board.key {
            continue;
        }
        resting |= board.initial == first_phase && !known_stage;
        let work_item = fields.get("workItem")?.as_object()?;
        let metadata = fields.get("metadata")?.as_object()?;
        let work_metadata = work_item.get("metadata").and_then(Value::as_object);
        let merged_field = |name| metadata.get(name).or_else(|| work_metadata?.get(name));
        let from_factory = work_item.get("provider").and_then(Value::as_str) == Some("factory");
        let source_field = |name| {
            if from_factory {
                merged_field(name)
            } else if matches!(name, "labels" | "state") {
                work_item.get(name)
            } else {
                work_metadata?.get(name)
            }
        };
        let external = fields
            .get("externalSource")
            .filter(|value| !value.is_null());
        if is_pull_request(external) {
            let state = source_field("state").and_then(Value::as_str);
            if matches!(state, Some("merged" | "closed"))
                || source_field("merged") == Some(&Value::Bool(true))
                || (state != Some("open") && finished)
                || source_field("draft") == Some(&Value::Bool(true))
            {
                continue;
            }
            let outdated = merged_field("reviewedHeadSha")
                .and_then(Value::as_str)
                .zip(merged_field("pullRequestHeadSha").and_then(Value::as_str))
                .is_some_and(|(reviewed, head)| {
                    !reviewed.eq_ignore_ascii_case(head)
                        && (reviewed.is_ascii() && head.is_ascii()
                            || reviewed.to_lowercase() != head.to_lowercase())
                });
            if merged_field("factoryAuthored") == Some(&Value::Bool(true))
                && merged_field("reviewVerdict").and_then(Value::as_str) == Some("request changes")
                && !outdated
            {
                changes_requested += 1;
            }
            if !resting {
                continue;
            }
            let opened = source_field("sourceCreatedAt")
                .and_then(Value::as_str)
                .and_then(date_millis)
                .or_else(|| {
                    fields
                        .get("createdAt")
                        .and_then(Value::as_str)
                        .and_then(date_millis)
                })?;
            if opened < now_ms - REVIEW_HORIZON_MS {
                stale += 1;
            } else {
                review += 1;
                oldest_opened_at =
                    Some(oldest_opened_at.map_or(opened, |oldest: i64| oldest.min(opened)));
            }
            continue;
        }
        let (Some(sessions), Some(history)) = (
            fields.get("sessions").and_then(Value::as_object),
            fields.get("stageHistory").and_then(Value::as_array),
        ) else {
            return None;
        };
        if resting && let Some(context) = triage_context {
            if !sessions.contains_key(context) {
                untriaged += 1;
            } else if awaits_triage_decision(board, &working, plan_phase, history)? {
                undecided += 1;
            }
        }
        if !(resting || in_triage) {
            continue;
        }
        let labels = source_field("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let mut bug = false;
        for label in labels {
            bug |= label.eq_ignore_ascii_case("bug");
            if !label.contains(':')
                && !GITHUB_TYPE_LABELS
                    .iter()
                    .any(|kind| label.eq_ignore_ascii_case(kind))
            {
                *areas.entry(label).or_default() += 1;
            }
        }
        if bug
            && build_role
                .is_some_and(|role| !sessions.contains_key(role) && !sessions.contains_key("plan"))
        {
            unplanned_bugs += 1;
        }
    }

    let mut output = Map::new();
    output.insert("failed".into(), json!(failed));
    output.insert("changesRequested".into(), json!(changes_requested));
    let mut review_value = Map::new();
    review_value.insert("count".into(), json!(review));
    if let Some(oldest) = oldest_opened_at {
        review_value.insert("oldestOpenedAt".into(), json!(iso_millis(oldest)));
    }
    output.insert("review".into(), Value::Object(review_value));
    output.insert("undecided".into(), json!(undecided));
    output.insert("untriaged".into(), json!(untriaged));
    output.insert("unplannedBugs".into(), json!(unplanned_bugs));
    output.insert("stale".into(), json!(stale));
    let largest = areas.into_iter().reduce(|best, candidate| {
        if candidate.1 > best.1
            || (candidate.1 == best.1 && collation.compare(candidate.0, best.0) == Ordering::Less)
        {
            candidate
        } else {
            best
        }
    });
    if let Some((area, count)) = largest {
        output.insert("sweep".into(), json!({"area": area, "count": count}));
    }
    Some(Value::Object(output))
}

fn board_for_work_item(board: Option<&Value>) -> Option<&str> {
    match board {
        None | Some(Value::Null) => Some("work"),
        Some(Value::String(key)) => Some(key),
        Some(_) => None,
    }
}

fn is_pull_request(external: Option<&Value>) -> bool {
    let Some(external) = external.and_then(Value::as_object) else {
        return false;
    };
    let integration = external.get("integrationId").and_then(Value::as_str);
    let kind = external.get("type").and_then(Value::as_str);
    (integration == Some("github") || integration == Some("gitlab")) && kind == Some("pull-request")
}

fn awaits_triage_decision(
    board: Board<'_>,
    working: &[&Phase<'_>],
    plan_phase: Option<&str>,
    history: &[Value],
) -> Option<bool> {
    let triage = board.triage?;
    let deepest = working.iter().rev().find_map(|phase| {
        history
            .iter()
            .any(|entry| entry.get("stage").and_then(Value::as_str) == Some(phase.key))
            .then_some(phase.key)
    });
    let Some(deepest) = deepest else {
        return Some(true);
    };
    let destination = if allows_transition(board, board.initial, deepest) {
        deepest
    } else {
        plan_phase.map_or(deepest, |phase| phase)
    };
    Some(destination == triage)
}

fn allows_transition(board: Board<'_>, from: &str, to: &str) -> bool {
    board
        .phases
        .iter()
        .find(|phase| phase.key == from)
        .is_some_and(|phase| phase.key == to || phase.next.contains(&to))
}

fn collation() -> Option<&'static CollatorBorrowed<'static>> {
    static COLLATOR: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
    COLLATOR
        .get_or_init(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok())
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Board<'static> = Board {
        key: "work",
        initial: "intake",
        phases: &[
            Phase {
                key: "intake",
                kind: "resting",
                role: None,
                next: &["triage", "planning"],
            },
            Phase {
                key: "triage",
                kind: "working",
                role: Some("triage"),
                next: &["intake"],
            },
            Phase {
                key: "planning",
                kind: "working",
                role: Some("work"),
                next: &["execute"],
            },
            Phase {
                key: "execute",
                kind: "working",
                role: Some("work"),
                next: &[],
            },
        ],
        triage: Some("triage"),
        build: Some("execute"),
    };

    #[test]
    fn starter_review_horizon_includes_exact_boundary() -> Result<(), &'static str> {
        let opened = "2026-04-01T00:00:00.000Z";
        let cards = [
            json!({
                "id": "at-boundary", "stages": ["intake"], "metadata": {},
                "externalSource": {"integrationId":"gitlab","type":"pull-request"},
                "workItem": {"provider":"gitlab","state":"open","metadata":{"sourceCreatedAt":opened}}
            }),
            json!({
                "id": "just-older", "stages": ["intake"], "metadata": {},
                "externalSource": {"integrationId":"github","type":"pull-request"},
                "createdAt": "2026-03-31T23:59:59.999Z",
                "workItem": {"provider":"github","state":"open","metadata":{"sourceCreatedAt":"unknown"}}
            }),
        ];
        let now = date_millis(opened).ok_or("invalid test date")? + REVIEW_HORIZON_MS;
        let result = count(WORK, &cards, &HashSet::new(), now).ok_or("unreadable fixture")?;
        assert_eq!(result["review"], json!({"count":1,"oldestOpenedAt":opened}));
        assert_eq!(result["stale"], 1);
        Ok(())
    }

    #[test]
    fn starter_triage_counts_only_cards_whose_next_move_is_triage() -> Result<(), &'static str> {
        let card = |id, stages, sessions, stage_history| {
            json!({
                "id": id, "stages": stages, "sessions": sessions, "stageHistory": stage_history,
                "metadata": {"labels":["BUG"]},
                "workItem": {"provider":"factory","metadata": null}
            })
        };
        let cards = [
            card("untriaged", json!([]), json!({}), json!([])),
            card(
                "undecided",
                json!(["intake"]),
                json!({"triage":"t"}),
                json!([{"stage":"triage"}]),
            ),
            card(
                "resumes-plan",
                json!(["intake"]),
                json!({"triage":"t","work":"w"}),
                json!([{"stage":"execute"},{"stage":"triage"}]),
            ),
            card(
                "triage-in-flight",
                json!(["triage"]),
                json!({"triage":"t","plan":"p"}),
                json!([]),
            ),
        ];
        let result = count(WORK, &cards, &HashSet::new(), 0).ok_or("unreadable fixture")?;
        assert_eq!(result["untriaged"], 1);
        assert_eq!(result["undecided"], 1);
        assert_eq!(result["unplannedBugs"], 2);
        Ok(())
    }
}
