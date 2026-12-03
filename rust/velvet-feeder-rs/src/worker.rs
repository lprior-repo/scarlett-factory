use std::collections::{HashMap, HashSet};

use anyhow::Result;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use url::form_urlencoded;

use crate::board::{self, Ready, path};
use crate::effects::{Effects, HttpFailure, first_line, log, request_id};
use crate::model::{
    ACTOR, Bead, BeadOwner, Card, CardRef, Decision, LEGACY, OWNER, PROJECT, Settlement, State,
    now, prefix,
};

const GPU_SLOTS: usize = 3;
const MAX_ACTIVE: usize = 8;
const MAX_PARKED: usize = 3;
const DECISION_PAGES: usize = 10;

type Cards = IndexMap<String, Card>;

#[derive(Default)]
struct Load {
    gpu: usize,
    active: usize,
    parked: usize,
    free: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CardList {
    work_items: Vec<Card>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecisionPage {
    decisions: Vec<Decision>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    work_item: CardRef,
}

struct Pass<'a> {
    io: &'a Effects,
    state: &'a mut State,
    wrote: bool,
}

pub(crate) fn run(io: &Effects, state: &mut State) -> Result<()> {
    let mut pass = Pass {
        io,
        state,
        wrote: false,
    };
    let result = pass.dispatch();
    if pass.wrote || pass.state.push_pending == Some(true) {
        pass.state.push_pending = Some(match io.bead_write(&["dolt", "push"]) {
            Ok(()) => false,
            Err(error) => {
                log(format_args!(
                    "dolt push failed, retrying next pass: {}",
                    first_line(&error.to_string())
                ));
                true
            }
        });
    }
    io.save(pass.state)?;
    result
}

impl Pass<'_> {
    fn dispatch(&mut self) -> Result<()> {
        let Ready {
            models,
            default_model,
            legacy,
        } = board::reconcile(self.io)?;
        let cards = cards(self.io, PROJECT)?;
        let legacy_cards = if legacy {
            self::cards(self.io, LEGACY)?
        } else {
            Cards::new()
        };
        for (id, card) in legacy_cards.iter().chain(&cards) {
            self.settle(id, card)?;
        }
        if models.is_empty() {
            return Ok(());
        }
        let active: Vec<_> = cards
            .iter()
            .filter(|(_, card)| card.active() && !self.settled(card))
            .collect();
        let ids: HashSet<_> = active
            .iter()
            .map(|(_, card)| card.reference.id.as_str())
            .collect();
        let decisions = latest(self.io, &ids)?;
        let mut slots: IndexMap<_, _> =
            models.into_iter().map(|id| (id, Load::default())).collect();
        for (id, card) in active {
            let decision = decisions.get(&card.reference.id);
            let parked = self.tend(id, card, decision)?;
            count(&mut slots, card, default_model.as_deref(), decision, parked);
        }
        for (model, load) in &mut slots {
            if load.parked >= MAX_PARKED {
                log(format_args!(
                    "{model}: {} cards parked, taking no new beads",
                    load.parked
                ));
            } else {
                load.free = GPU_SLOTS
                    .saturating_sub(load.gpu)
                    .min(MAX_ACTIVE.saturating_sub(load.active));
            }
        }
        self.resume_intake(&cards, &mut slots)?;
        self.fill(&cards, &legacy_cards, &mut slots)
    }

    fn resume_intake(&self, cards: &Cards, slots: &mut IndexMap<&str, Load>) -> Result<()> {
        for (id, card) in cards {
            if !card.has_stage("intake") || self.settled(card) {
                continue;
            }
            let Some(model) = card.model().filter(|model| !model.is_empty()) else {
                continue;
            };
            let Some(load) = slots.get_mut(model).filter(|load| load.free > 0) else {
                continue;
            };
            move_card(self.io, &card.reference, id)?;
            log(format_args!("{id}: moved to Planning on {model}"));
            load.free = load.free.saturating_sub(1);
        }
        Ok(())
    }

    fn fill(
        &mut self,
        cards: &Cards,
        legacy: &Cards,
        slots: &mut IndexMap<&str, Load>,
    ) -> Result<()> {
        if !slots.values().any(|load| load.free > 0) {
            return Ok(());
        }
        let mut ready: Vec<Bead> = self.io.bead_json(&["ready", "-n", "1000", "--json"])?;
        ready.retain(|bead| {
            bead.issue_type != "epic"
                && bead.status == "open"
                && matches!(bead.assignee.as_deref(), None | Some("" | OWNER))
                && !cards.contains_key(&bead.id)
                && !legacy.contains_key(&bead.id)
        });
        ready.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        for bead in ready {
            // A tie belongs to the model visited first, not the last maximum.
            let next = slots
                .iter_mut()
                .filter(|(_, load)| load.free > 0)
                .reduce(|best, other| {
                    if other.1.free > best.1.free {
                        other
                    } else {
                        best
                    }
                });
            let Some((model, load)) = next else { break };
            if self.claim_and_dispatch(&bead, model)? {
                load.free = load.free.saturating_sub(1);
            }
        }
        Ok(())
    }

    fn claim_and_dispatch(&mut self, bead: &Bead, model: &str) -> Result<bool> {
        let id = bead.id.as_str();
        let claim: &[&str] = match bead.assignee.as_deref() {
            None | Some("") => &["update", id, "--claim"],
            Some(_) => &["update", id, "--status", "in_progress"],
        };
        if let Err(error) = self.write(claim) {
            log(format_args!(
                "{id}: claim refused, skipping ({})",
                first_line(&error.to_string())
            ));
            return Ok(false);
        }
        let card = match create_card(self.io, bead, model) {
            Ok(card) => card,
            Err(error) => {
                self.release(id)?;
                return Err(error);
            }
        };
        move_card(self.io, &card, id)?;
        log(format_args!("{id}: dispatched on {model}"));
        Ok(true)
    }

    fn settled(&self, card: &Card) -> bool {
        self.state.settled.contains_key(&card.reference.id)
    }

    fn settle(&mut self, id: &str, card: &Card) -> Result<()> {
        if self.settled(card) {
            return Ok(());
        }
        let settlement = if let Some(pr) = card.merged_pull_request().filter(|pr| !pr.is_empty()) {
            self.write(&["close", id, "--reason", &format!("Merged in {pr}")])?;
            log(format_args!("{id}: closed ({pr})"));
            Settlement::Closed
        } else if card.has_stage("canceled") {
            self.wrote = true;
            self.release(id)?;
            self.write(&[
                "comments",
                "add",
                id,
                &format!(
                    "Factory card \"{}\" was canceled; claim released.",
                    card.title
                ),
            ])?;
            log(format_args!("{id}: released (card canceled)"));
            Settlement::Released
        } else if card.has_stage("done") {
            self.write(&["comments", "add", id, &format!("Factory card \"{}\" finished without a merged pull request; needs a person to decide whether the bead is done.", card.title)])?;
            log(format_args!("{id}: flagged (done without merge)"));
            Settlement::Flagged
        } else {
            return Ok(());
        };
        self.state
            .settled
            .insert(card.reference.id.clone(), settlement);
        Ok(())
    }

    fn release(&self, id: &str) -> Result<()> {
        let owners: Vec<BeadOwner> = self.io.bead_json(&["show", id, "--json"])?;
        if owners.first().and_then(|owner| owner.assignee.as_deref()) == Some(ACTOR) {
            self.io
                .bead_write(&["update", id, "--status", "open", "--assignee", ""])
        } else {
            self.io.bead_write(&["update", id, "--status", "open"])
        }
    }

    fn tend(&mut self, id: &str, card: &Card, decision: Option<&Decision>) -> Result<bool> {
        let Some(decision) =
            decision.filter(|d| d.status == "failed" && !card.entered_after(&d.created_at))
        else {
            return Ok(false);
        };
        let failure = format!(
            "{} run failed ({})",
            decision.role.as_deref().unwrap_or("phase"),
            decision.failure_code.as_deref().unwrap_or("unknown")
        );
        if decision.can_retry == Some(true) && !self.state.retried.contains_key(&decision.id) {
            self.state.retried.insert(decision.id.clone(), now());
            match self
                .io
                .post::<Value>(&path(&format!("/decisions/{}/retry", decision.id)), None)
            {
                Ok(_) => {
                    log(format_args!("{id}: retried, {failure}"));
                    return Ok(false);
                }
                Err(error) if HttpFailure::refused(&error) => {
                    log(format_args!(
                        "{id}: retry refused, {failure}: {}",
                        first_line(&error.to_string())
                    ));
                }
                Err(error) => {
                    self.state.retried.shift_remove(&decision.id);
                    log(format_args!(
                        "{id}: retry not sent, {failure}: {}; trying again next pass",
                        first_line(&error.to_string())
                    ));
                    return Ok(true);
                }
            }
        }
        if !self.state.reported.contains_key(&decision.id) {
            self.write(&["comments", "add", id, &format!(
                "Factory card \"{}\" is parked: its {failure} and Factory will not run it again ({}). A person must restart or cancel the card.",
                card.title, prefix(decision.last_error.as_deref().unwrap_or_default(), 300)
            )])?;
            self.state.reported.insert(decision.id.clone(), now());
            log(format_args!("{id}: parked, {failure}"));
        }
        Ok(true)
    }

    fn write(&mut self, args: &[&str]) -> Result<()> {
        self.wrote = true;
        self.io.bead_write(args)
    }
}

fn cards(io: &Effects, project: &str) -> Result<Cards> {
    let CardList { work_items } = io.get(&format!("/web/factory/projects/{project}/work-items"))?;
    Ok(work_items
        .into_iter()
        .filter_map(|card| {
            let (_, tag) = card.title.split_once('[')?;
            let (tag, _) = tag.split_once(']')?;
            let suffix = tag.strip_prefix("vb-")?;
            if !card.title.starts_with('[')
                || suffix.is_empty()
                || !suffix
                    .bytes()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'.')
            {
                return None;
            }
            Some((tag.into(), card))
        })
        .collect())
}

fn latest(io: &Effects, ids: &HashSet<&str>) -> Result<HashMap<String, Decision>> {
    let mut latest = HashMap::new();
    let mut before = None::<String>;
    for _ in 0..DECISION_PAGES {
        if latest.len() == ids.len() {
            break;
        }
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("limit", "50");
        if let Some(cursor) = before.as_deref() {
            query.append_pair("before", cursor);
        }
        let DecisionPage {
            decisions,
            next_cursor,
        } = io.get(&path(&format!("/decisions?{}", query.finish())))?;
        for mut decision in decisions {
            if let Some(id) = decision
                .work_item_id
                .take()
                .filter(|id| ids.contains(id.as_str()))
            {
                latest.entry(id).or_insert(decision);
            }
        }
        before = next_cursor.filter(|cursor| !cursor.is_empty());
        if before.is_none() {
            break;
        }
    }
    Ok(latest)
}

fn count(
    slots: &mut IndexMap<&str, Load>,
    card: &Card,
    default: Option<&str>,
    decision: Option<&Decision>,
    parked: bool,
) {
    let model = card.model();
    let Some(load) = model.or(default).and_then(|model| slots.get_mut(model)) else {
        return;
    };
    if model.is_none_or(str::is_empty)
        && decision.is_none_or(|d| !d.in_flight() || card.entered_after(&d.created_at))
    {
        return;
    }
    if parked {
        load.parked = load.parked.saturating_add(1);
    } else {
        load.active = load.active.saturating_add(1);
        load.gpu = load.gpu.saturating_add(usize::from(card.uses_gpu()));
    }
}

fn create_card(io: &Effects, bead: &Bead, model: &str) -> Result<CardRef> {
    let title = format!("[{}] {}", bead.id, bead.title);
    let Created { work_item } = io.post(&path("/work-items"), Some(&json!({
        "title": prefix(&title, 500), "description": description(bead), "board": "work",
        "metadata": {"workerModelId": model},
        "externalSource": {"integrationId": "beads", "type": "issue", "externalId": format!("beads:{}", bead.id)}
    })))?;
    Ok(work_item)
}

fn description(bead: &Bead) -> String {
    let notes = format!(
        concat!(
            "---\nNotes from the repository owner for this Factory card:\n",
            "- This card implements bead {}. The coordinator already claimed it in the beads database. Do not run `bd` in this clone: its tracker config points at a stale remote. Put follow-up work in the pull request description.\n",
            "- This Factory session's directory under ~/src/isoloated/scarlett/ is the isolated workspace the owner assigned for this bead. Session setup initialized a colocated JJ repository. Before editing, check that `git rev-parse --show-toplevel` and `jj root` both resolve to this checkout, and stop if they do not.\n",
            "- The owner asks you to commit on this session's branch, push it, and open a pull request against main. Do not merge it.\n",
            "- No assistant, model, or tool attribution in commits, pull request text, code, or comments."
        ),
        bead.id
    );
    let header = format!(
        "Bead {} · P{} · {}\n\n",
        bead.id, bead.priority, bead.issue_type
    );
    let room = 8000_usize
        .saturating_sub(header.encode_utf16().count())
        .saturating_sub(notes.encode_utf16().count())
        .saturating_sub(64);
    let body = bead
        .description
        .as_deref()
        .unwrap_or_default()
        .trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}');
    let body = if body.is_empty() {
        "(no description in the bead)"
    } else {
        body
    };
    let shortened = prefix(body, room);
    let suffix = if shortened.len() == body.len() {
        ""
    } else {
        "\n\n[bead description truncated]"
    };
    format!("{header}{shortened}{suffix}\n\n{notes}")
}

fn move_card(io: &Effects, card: &CardRef, id: &str) -> Result<()> {
    io.post::<Value>(
        &path(&format!("/work-items/{}/transition", card.id)),
        Some(&json!({
            "board": "work", "stage": "planning", "expectedRevision": card.revision,
            "requestId": request_id()?, "cause": format!("velvet feeder dispatched {id}")
        })),
    )
    .map(drop)
}
