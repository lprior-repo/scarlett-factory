use std::collections::{HashMap, HashSet};

use anyhow::Result;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use url::form_urlencoded;

use crate::board::{self, ReadyLane, path};
use crate::effects::{Effects, HttpFailure, first_line, log, request_id};
use crate::model::{
    ACTOR, Bead, BeadOwner, Card, CardRef, Decision, OWNER, Settlement, State, now, prefix,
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
}

struct LaneCards {
    lane: ReadyLane,
    cards: Cards,
    parked: HashSet<String>,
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
        let lanes = board::reconcile(self.io)?;
        let mut projects = Vec::with_capacity(lanes.len());
        let mut carded = HashSet::new();
        for lane in lanes {
            let cards = cards(self.io, &lane.project_id)?;
            for (bead_id, card) in &cards {
                carded.insert(bead_id.clone());
                self.settle(bead_id, card)?;
            }
            let active: Vec<_> = cards
                .iter()
                .filter(|(_, card)| card.active() && !self.settled(card))
                .collect();
            let ids: HashSet<_> = active
                .iter()
                .map(|(_, card)| card.reference.id.as_str())
                .collect();
            let decisions = latest(self.io, &lane.project_id, &ids)?;
            let mut parked = HashSet::new();
            for (bead_id, card) in active {
                if self.tend(
                    &lane.project_id,
                    bead_id,
                    card,
                    decisions.get(&card.reference.id),
                )? {
                    parked.insert(card.reference.id.clone());
                }
            }
            projects.push(LaneCards {
                lane,
                cards,
                parked,
            });
        }
        let mut ready: Vec<Bead> = self.io.bead_json(&["ready", "-n", "1000", "--json"])?;
        ready.retain(|bead| {
            bead.issue_type != "epic"
                && bead.status == "open"
                && matches!(bead.assignee.as_deref(), None | Some("" | OWNER))
                && !carded.contains(&bead.id)
        });
        ready.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        let mut ready = ready.into_iter();
        for project in projects {
            self.fill_lane(project, &mut ready)?;
        }
        Ok(())
    }

    fn fill_lane(
        &mut self,
        project: LaneCards,
        ready: &mut std::vec::IntoIter<Bead>,
    ) -> Result<()> {
        let LaneCards {
            lane,
            cards,
            parked,
        } = project;
        let mut load = Load::default();
        for card in cards
            .values()
            .filter(|card| !parked.contains(&card.reference.id) && card.active())
        {
            load.active = load.active.saturating_add(1);
            load.gpu = load.gpu.saturating_add(usize::from(card.uses_gpu()));
        }
        load.parked = parked.len();
        let mut free = GPU_SLOTS
            .saturating_sub(load.gpu)
            .min(MAX_ACTIVE.saturating_sub(load.active));
        if load.parked >= MAX_PARKED {
            log(format_args!(
                "lane {}: {} cards parked, taking no new beads",
                lane.key, load.parked
            ));
            free = 0;
        }
        for (bead_id, card) in &cards {
            if free == 0 {
                break;
            }
            if !card.has_stage("intake") || self.settled(card) {
                continue;
            }
            move_card(self.io, &lane.project_id, &card.reference, bead_id)?;
            log(format_args!(
                "{bead_id}: moved to Planning in lane {}",
                lane.key
            ));
            free = free.saturating_sub(1);
        }
        while free > 0 {
            let Some(bead) = ready.next() else { break };
            if self.claim_and_dispatch(&lane, &bead)? {
                free = free.saturating_sub(1);
            }
        }
        Ok(())
    }

    fn claim_and_dispatch(&mut self, lane: &ReadyLane, bead: &Bead) -> Result<bool> {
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
        let card = match create_card(self.io, &lane.project_id, bead) {
            Ok(card) => card,
            Err(error) => {
                self.release(id)?;
                return Err(error);
            }
        };
        move_card(self.io, &lane.project_id, &card, id)?;
        log(format_args!("{id}: dispatched to lane {}", lane.key));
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

    fn tend(
        &mut self,
        project_id: &str,
        id: &str,
        card: &Card,
        decision: Option<&Decision>,
    ) -> Result<bool> {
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
            match self.io.post::<Value>(
                &path(project_id, &format!("/decisions/{}/retry", decision.id)),
                None,
            ) {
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
    let CardList { work_items } = io.get(&path(project, "/work-items"))?;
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

fn latest(
    io: &Effects,
    project_id: &str,
    ids: &HashSet<&str>,
) -> Result<HashMap<String, Decision>> {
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
        } = io.get(&path(project_id, &format!("/decisions?{}", query.finish())))?;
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

fn create_card(io: &Effects, project_id: &str, bead: &Bead) -> Result<CardRef> {
    let title = format!("[{}] {}", bead.id, bead.title);
    let Created { work_item } = io.post(&path(project_id, "/work-items"), Some(&json!({
        "title": prefix(&title, 500), "description": description(bead), "board": "work",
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

fn move_card(io: &Effects, project_id: &str, card: &CardRef, id: &str) -> Result<()> {
    io.post::<Value>(
        &path(project_id, &format!("/work-items/{}/transition", card.id)),
        Some(&json!({
            "board": "work", "stage": "planning", "expectedRevision": card.revision,
            "requestId": request_id()?, "cause": format!("velvet feeder dispatched {id}")
        })),
    )
    .map(drop)
}
