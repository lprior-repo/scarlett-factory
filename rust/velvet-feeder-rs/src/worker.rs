use std::collections::{HashMap, HashSet};

use anyhow::Result;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use url::form_urlencoded;

use crate::board::{self, ReadyLane, path};
use crate::effects::{Effects, HttpFailure, first_line, log, request_id};
use crate::model::{
    Bead, BeadOwner, Card, CardRef, Decision, Settlement, State, now, prefix,
};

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
        pass.state.push_pending = Some(true);
        io.save(pass.state)?;
        if let Err(error) = io.bead_write(&["dolt", "push"]) {
            log(format_args!(
                "dolt push failed, retrying next pass: {}",
                first_line(&error.to_string())
            ));
        } else {
            pass.state.push_pending = Some(false);
        }
    }
    io.save(pass.state)?;
    result
}

impl Pass<'_> {
    fn dispatch(&mut self) -> Result<()> {
        let lane_results = board::reconcile(self.io)?;
        let mut failures = Vec::new();
        let lanes: Vec<ReadyLane> = lane_results
            .into_iter()
            .filter_map(|result| match result {
                Ok(lane) => Some(lane),
                Err(error) => {
                    failures.push(first_line(&error.to_string()).to_owned());
                    None
                }
            })
            .collect();
        if lanes.is_empty() {
            return if failures.is_empty() {
                Ok(())
            } else {
                anyhow::bail!("Fleet400 lane errors: {}", failures.join("; "))
            };
        }
        self.recover_admissions(&lanes, &mut failures);
        let mut projects = Vec::with_capacity(lanes.len());
        let mut carded = HashSet::new();
        for lane in lanes {
            match self.process_lane(lane) {
                Ok((project, lane_failures)) => {
                    carded.extend(project.cards.keys().cloned());
                    projects.push(project);
                    failures.extend(lane_failures);
                }
                Err(error) => failures.push(first_line(&error.to_string()).to_owned()),
            }
        }
        if projects.is_empty() {
            return if failures.is_empty() {
                Ok(())
            } else {
                anyhow::bail!("Fleet400 lane errors: {}", failures.join("; "))
            };
        }
        let mut ready: Vec<Bead> = self.io.bead_json(&["ready", "-n", "1000", "--json"])?;
        ready.retain(|bead| {
            bead.issue_type != "epic"
                && bead.status == "open"
                && bead.assignee.as_deref().is_none_or(|owner| {
                    owner.is_empty() || owner == self.io.owner()
                })
        });
        ready.retain(|bead| !carded.contains(&bead.id) && !self.state.admissions.contains_key(&bead.id));
        ready.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.created_at.cmp(&b.created_at)));
        let mut ready = ready.into_iter();
        for project in projects {
            if let Err(error) = self.fill_lane(project, &mut ready) {
                failures.push(first_line(&error.to_string()).to_owned());
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            anyhow::bail!("Fleet400 lane errors: {}", failures.join("; "))
        }
    }

    fn process_lane(&mut self, lane: ReadyLane) -> Result<(LaneCards, Vec<String>)> {
        let cards = cards(self.io, &lane.project_id)?;
        let mut settlement_failures = Vec::new();
        for (bead_id, card) in &cards {
            if let Err(error) = self.settle(&lane.project_id, bead_id, card) {
                settlement_failures.push(format!("{bead_id}: {}", first_line(&error.to_string())));
            }
        }
        let active: Vec<_> = cards.iter()
            .filter(|(_, card)| card.active() && !self.settled(card))
            .collect();
        if active.is_empty() {
            return Ok((LaneCards { lane, cards, parked: HashSet::new() }, settlement_failures));
        }
        let ids: HashSet<_> = active.iter().map(|(_, card)| card.reference.id.as_str()).collect();
        let decisions = latest(self.io, &lane.project_id, &ids)?;
        let mut parked: HashSet<String> = self.state.reported.keys().filter_map(|decision_id| {
            decisions.get(decision_id)
                .and_then(|decision| decision.work_item_id.as_deref())
                .and_then(|work_item_id| cards.values().find(|card| card.reference.id == work_item_id))
                .map(|card| card.reference.id.clone())
        }).collect();
        for (bead_id, card) in active {
            if self.tend(&lane.project_id, bead_id, card, decisions.get(&card.reference.id))? {
                parked.insert(card.reference.id.clone());
            }
        }
        Ok((LaneCards { lane, cards, parked }, settlement_failures))
    }

    fn recover_admissions(&mut self, lanes: &[ReadyLane], failures: &mut Vec<String>) {
        let pending: Vec<_> = self.state.admissions.keys().cloned().collect();
        for id in pending {
            if id.starts_with("settlement:") {
                if let Err(error) = self.recover_settlement(&id) {
                    failures.push(first_line(&error.to_string()).to_owned());
                }
                continue;
            }
            let Some(project_id) = self.state.admissions.get(&id)
                .and_then(|entry| entry.get("projectId"))
                .and_then(Value::as_str)
                .map(str::to_owned) else {
                    failures.push(format!("admission journal entry for {id} has no projectId"));
                    continue;
                };
            let Some(lane) = lanes.iter().find(|lane| lane.project_id == project_id) else {
                continue;
            };
            let result = if self.admission_phase(&id) == "claimed" {
                self.resume_admission(&id, lane, None)
            } else {
                cards(self.io, &lane.project_id).and_then(|lane_cards| {
                    let found = lane_cards.get(&id).map(|card| (
                        lane.project_id.clone(),
                        CardRef { id: card.reference.id.clone(), revision: card.reference.revision },
                        card.has_stage("intake"),
                    ));
                    self.resume_admission(&id, lane, found)
                })
            };
            if let Err(error) = result {
                failures.push(first_line(&error.to_string()).to_owned());
            }
        }
    }

    fn recover_settlement(&mut self, key: &str) -> Result<()> {
        let bead_id = self.state.admissions.get(key)
            .and_then(|entry| entry.get("beadId"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("settlement journal entry {key} lacks beadId"))?
            .to_owned();
        let card_id = self.state.admissions.get(key)
            .and_then(|entry| entry.get("cardId"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("settlement journal entry {key} lacks cardId"))?
            .to_owned();
        let Some(settlement) = self.state.admissions.get(key)
            .and_then(|entry| entry.get("settlement"))
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            anyhow::bail!("settlement journal entry {key} lacks settlement kind");
        };
        if settlement.starts_with("close:") {
            let bead = self.admission_bead(&bead_id)?;
            if bead.status != "closed" {
                log(format_args!("{bead_id}: close acknowledgement unknown; preserving durable intent"));
                return Ok(());
            }
            self.state.settled.insert(card_id, Settlement::Closed);
        } else if settlement == "release_pending" {
            let observed = self.admission_bead(&bead_id)?;
            let released = observed.status == "open"
                && !matches!(observed.assignee.as_deref(), Some(owner)
                    if owner == self.io.actor() || owner == self.io.owner());
            if !released {
                self.release(&bead_id)?;
            }
            self.state.admissions.shift_remove(key);
            self.persist()?;
            return Ok(());
        } else if settlement == "done_release_pending" {
            let observed = self.admission_bead(&bead_id)?;
            let released = observed.status == "open"
                && !matches!(observed.assignee.as_deref(), Some(owner)
                    if owner == self.io.actor() || owner == self.io.owner());
            if !released {
                self.release(&bead_id)?;
            }
            self.state.settled.insert(card_id, Settlement::Flagged);
            self.state.admissions.shift_remove(key);
            self.persist()?;
            return Ok(());
        } else if settlement == "cancel_release_pending" {
            let observed = self.admission_bead(&bead_id)?;
            let released = observed.status == "open"
                && !matches!(observed.assignee.as_deref(), Some(owner)
                    if owner == self.io.actor() || owner == self.io.owner());
            if !released {
                if let Err(error) = self.release(&bead_id) {
                    let after = self.admission_bead(&bead_id)?;
                    let released_after = after.status == "open"
                        && !matches!(after.assignee.as_deref(), Some(owner)
                            if owner == self.io.actor() || owner == self.io.owner());
                    if !released_after || HttpFailure::definitely_refused(&error) {
                        return Err(error);
                    }
                }
            }
            self.settlement_phase(key, "cancel_comment_pending")?;
            return Ok(());
        } else if settlement == "cancel_comment_pending" || settlement == "done_comment_pending" {
            self.settlement_phase(key, "comment_in_flight")?;
            let comment = if settlement == "cancel_comment_pending" {
                "Factory card was canceled; claim released."
            } else {
                "Factory card finished without a merged pull request; needs a person to decide whether the bead is done."
            };
            self.write(&["comments", "add", &bead_id, comment])?;
            let result = if settlement == "cancel_comment_pending" { Settlement::Released } else { Settlement::Flagged };
            self.state.settled.insert(card_id, result);
        } else if settlement == "cancel_comment_in_flight" || settlement == "done_comment_in_flight" || settlement == "comment_in_flight" {
            log(format_args!("{bead_id}: settlement comment acknowledgement unknown; preserving durable intent"));
            return Ok(());
        } else {
            log(format_args!("{bead_id}: settlement acknowledgement unknown; preserving durable intent"));
            return Ok(());
        }
        self.state.admissions.shift_remove(key);
        self.persist()
    }

    fn resume_admission(
        &mut self,
        id: &str,
        lane: &ReadyLane,
        found: Option<(String, CardRef, bool)>,
    ) -> Result<()> {
        if self.admission_phase(id) == "release_pending" {
            let observed = self.admission_bead(id)?;
            let released = observed.status == "open"
                && !matches!(observed.assignee.as_deref(), Some(owner)
                    if owner == self.io.actor() || owner == self.io.owner());
            if !released {
                if let Err(error) = self.release(id) {
                    let after = self.admission_bead(id)?;
                    let released_after = after.status == "open"
                        && !matches!(after.assignee.as_deref(), Some(owner)
                            if owner == self.io.actor() || owner == self.io.owner());
                    if !released_after || HttpFailure::definitely_refused(&error) {
                        return Err(error);
                    }
                }
            }
            self.remove_admission(id)?;
            return Ok(());
        }
        if let Some((project_id, card, intake)) = found {
            if intake { move_card(self.io, &project_id, &card, id)?; }
            self.remove_admission(id)?;
            log(format_args!("{id}: recovered existing factory card"));
            return Ok(());
        }
        let phase = self.admission_phase(id).to_owned();
        if matches!(phase.as_str(), "create_in_flight" | "create_unknown" | "created") {
            log(format_args!("{id}: card creation acknowledgement unknown; keeping claim and journal"));
            return Ok(());
        }
        if phase == "claimed" {
            let bead = self.admission_bead(id)?;
            if !self.owns_in_progress(&bead) {
                self.remove_admission(id)?;
                log(format_args!("{id}: ownership changed before card creation; admission released"));
                return Ok(());
            }
            self.create_and_dispatch(lane, &bead)?;
            return Ok(());
        }
        let bead = self.admission_bead(id)?;
        let assignee = bead.assignee.as_deref().unwrap_or_default();
        if !assignee.is_empty() && assignee != self.io.owner() && assignee != self.io.actor() {
            self.remove_admission(id)?;
            return Ok(());
        }
        if assignee.is_empty() {
            if let Err(error) = self.write(&["update", id, "--claim"]) {
                let observed = self.admission_bead(id)?;
                if observed.assignee.as_deref() != Some(self.io.actor()) {
                    if HttpFailure::definitely_refused(&error) {
                        self.remove_admission(id)?;
                        return Ok(());
                    }
                    return Err(error);
                }
            }
        } else if assignee == self.io.owner() {
            if let Err(error) = self.write(&["update", id, "--status", "in_progress"]) {
                let observed = self.admission_bead(id)?;
                if observed.assignee.as_deref() != Some(self.io.owner()) {
                    if HttpFailure::definitely_refused(&error) {
                        self.remove_admission(id)?;
                        return Ok(());
                    }
                    return Err(error);
                }
            }
        }
        let observed = self.admission_bead(id)?;
        if !self.owns_in_progress(&observed) {
            anyhow::bail!("claim ownership for {id} was not confirmed");
        }
        self.set_admission_phase(id, "claimed", lane)?;
        self.create_and_dispatch(lane, &observed)
    }

    fn owns_in_progress(&self, bead: &Bead) -> bool {
        bead.status == "in_progress"
            && matches!(bead.assignee.as_deref(), Some(owner)
                if owner == self.io.owner() || owner == self.io.actor())
    }

    fn admission_phase(&self, id: &str) -> &str {
        self.state.admissions.get(id)
            .and_then(|entry| entry.get("phase"))
            .and_then(Value::as_str).unwrap_or("claim_pending")
    }

    fn create_and_dispatch(&mut self, lane: &ReadyLane, bead: &Bead) -> Result<()> {
        let id = bead.id.as_str();
        if matches!(self.admission_phase(id), "created" | "create_in_flight" | "create_unknown") {
            let observed = cards(self.io, &lane.project_id)?;
            if let Some(card) = observed.get(id) {
                let reference = CardRef { id: card.reference.id.clone(), revision: card.reference.revision };
                return self.dispatch_created(lane, id, &reference);
            }
            if self.admission_phase(id) == "create_unknown" {
                log(format_args!("{id}: card creation acknowledgement unknown; keeping claim and journal"));
                return Ok(());
            }
            self.set_admission_phase(id, "create_unknown", lane)?;
            return Ok(());
        }
        self.set_admission_phase(id, "create_in_flight", lane)?;
        match create_card(self.io, &lane.project_id, bead) {
            Ok(card) => self.dispatch_created(lane, id, &card),
            Err(error) => {
                if HttpFailure::definitely_refused(&error) {
                    self.set_admission_phase(id, "release_pending", lane)?;
                    self.release(id)?;
                    self.remove_admission(id)?;
                    return Err(error);
                }
                self.set_admission_phase(id, "create_unknown", lane)?;
                let found = cards(self.io, &lane.project_id)?;
                if let Some(card) = found.get(id) {
                    let reference = CardRef { id: card.reference.id.clone(), revision: card.reference.revision };
                    return self.dispatch_created(lane, id, &reference);
                }
                Err(error)
            }
        }
    }

    fn dispatch_created(&mut self, lane: &ReadyLane, id: &str, card: &CardRef) -> Result<()> {
        self.set_admission_card(id, &lane.project_id, card)?;
        move_card(self.io, &lane.project_id, card, id)?;
        self.remove_admission(id)?;
        log(format_args!("{id}: dispatched to lane {}", lane.key));
        Ok(())
    }

    fn admission_bead(&self, id: &str) -> Result<Bead> {
        self.io.bead_json::<Vec<Bead>>(&["show", id, "--json"])?.into_iter().next()
            .ok_or_else(|| anyhow::anyhow!("bead {id} disappeared during admission"))
    }

    fn set_admission_phase(&mut self, id: &str, phase: &str, lane: &ReadyLane) -> Result<()> {
        let entry = self.state.admissions.entry(id.to_owned()).or_insert_with(|| json!({
            "beadId": id, "projectId": lane.project_id, "phase": phase
        }));
        entry["projectId"] = json!(lane.project_id);
        entry["phase"] = json!(phase);
        self.persist()
    }

    fn set_admission_card(&mut self, id: &str, project_id: &str, card: &CardRef) -> Result<()> {
        let Some(entry) = self.state.admissions.get_mut(id) else {
            anyhow::bail!("admission for {id} disappeared before card acknowledgement")
        };
        entry["projectId"] = json!(project_id);
        entry["cardId"] = json!(card.id);
        entry["phase"] = json!("created");
        self.persist()
    }

    fn settlement_phase(&mut self, key: &str, phase: &str) -> Result<()> {
        let entry = self.state.admissions.get_mut(key)
            .ok_or_else(|| anyhow::anyhow!("settlement intent {key} disappeared"))?;
        entry["settlement"] = json!(phase);
        self.persist()
    }

    fn persist(&self) -> Result<()> { self.io.save(self.state) }

    fn remove_admission(&mut self, id: &str) -> Result<()> {
        self.state.admissions.shift_remove(id);
        self.persist()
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
        let mut free = lane
            .gpu_slots
            .saturating_sub(load.gpu)
            .min(lane.max_active.saturating_sub(load.active));
        if load.parked > 0 && load.parked >= lane.max_parked {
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
            Some(owner) if owner == self.io.owner() => &["update", id, "--status", "in_progress"],
            Some(_) => return Ok(false),
        };
        self.set_admission_phase(id, "claim_pending", lane)?;
        if let Err(error) = self.write(claim) {
            let observed = self.admission_bead(id)?;
            if !self.owns_in_progress(&observed) {
                if HttpFailure::definitely_refused(&error) {
                    self.remove_admission(id)?;
                    log(format_args!("{id}: claim refused, skipping ({})", first_line(&error.to_string())));
                    return Ok(false);
                }
                return Err(error);
            }
        }
        let observed = self.admission_bead(id)?;
        if !self.owns_in_progress(&observed) {
            self.remove_admission(id)?;
            return Ok(false);
        }
        self.set_admission_phase(id, "claimed", lane)?;
        self.create_and_dispatch(lane, &observed)?;
        Ok(true)
    }

    fn settled(&self, card: &Card) -> bool {
        self.state.settled.contains_key(&card.reference.id)
    }

    fn settle(&mut self, project_id: &str, id: &str, card: &Card) -> Result<()> {
        if self.settled(card) {
            return Ok(());
        }
        let intent = settlement_key(&card.reference.id);
        if self.state.admissions.contains_key(&intent) {
            self.recover_settlement(&intent)?;
            return Ok(());
        }
        let planned = if let Some(pr) = card.merged_pull_request().filter(|pr| !pr.is_empty()) {
            Some((Settlement::Closed, format!("close:{pr}")))
        } else if card.has_stage("canceled") {
            Some((Settlement::Released, "canceled".to_owned()))
        } else if card.has_stage("done") {
            Some((Settlement::Flagged, "done".to_owned()))
        } else {
            None
        };
        let Some((settlement, kind)) = planned else { return Ok(()) };
        let journal_kind = match kind.as_str() {
            "canceled" => "cancel_release_pending".to_owned(),
            "done" => "done_comment_pending".to_owned(),
            _ => kind,
        };
        self.state.admissions.insert(intent.clone(), json!({
            "kind": "settlement", "beadId": id, "projectId": project_id,
            "cardId": card.reference.id, "phase": "effect_unknown",
            "settlement": journal_kind
        }));
        self.persist()?;
        let effect = if let Some(pr) = card.merged_pull_request().filter(|pr| !pr.is_empty()) {
            self.write(&["close", id, "--reason", &format!("Merged in {pr}")])
        } else if card.has_stage("done") {
            self.settlement_phase(&intent, "comment_in_flight")?;
            self.write(&["comments", "add", id, &format!(
                "Factory card \"{}\" finished without a merged pull request; needs a person to decide whether the bead is done.", card.title
            )])
        } else if card.has_stage("canceled") {
            let release = self.release(id);
            match release {
                Ok(()) => {
                    self.settlement_phase(&intent, "cancel_comment_pending")?;
                    self.settlement_phase(&intent, "cancel_comment_in_flight")?;
                    self.write(&[
                        "comments", "add", id,
                        &format!("Factory card \"{}\" was canceled; claim released.", card.title),
                    ])
                }
                Err(error) => Err(error),
            }
        } else {
            self.write(&["comments", "add", id, &format!(
                "Factory card \"{}\" finished without a merged pull request; needs a person to decide whether the bead is done.", card.title
            )])
        };
        if let Err(error) = effect {
            if HttpFailure::definitely_refused(&error) {
                self.state.admissions.shift_remove(&intent);
                self.persist()?;
                log(format_args!("{id}: settlement was definitively refused; intent cleared for retry: {}", first_line(&error.to_string())));
            } else {
                log(format_args!("{id}: settlement acknowledgement unknown; preserving durable intent: {}", first_line(&error.to_string())));
            }
            return Ok(());
        }
        self.state.settled.insert(card.reference.id.clone(), settlement);
        self.state.admissions.shift_remove(&intent);
        self.persist()?;
        if card.has_stage("canceled") {
            log(format_args!("{id}: released (card canceled)"));
        } else if let Some(pr) = card.merged_pull_request().filter(|pr| !pr.is_empty()) {
            log(format_args!("{id}: closed ({pr})"));
        } else if card.has_stage("done") {
            log(format_args!("{id}: flagged (done without merge)"));
        } else {
            log(format_args!("{id}: closed"));
        }
        Ok(())
    }

    fn release(&mut self, id: &str) -> Result<()> {
        let owners: Vec<BeadOwner> = self.io.bead_json(&["show", id, "--json"])?;
        match owners.first().and_then(|owner| owner.assignee.as_deref()) {
            Some(actor) if actor == self.io.actor() => {
                self.write(&["update", id, "--status", "open", "--assignee", ""])
            }
            None | Some("") => self.write(&["update", id, "--status", "open"]),
            Some(owner) if owner == self.io.owner() => {
                self.write(&["update", id, "--status", "open"])
            }
            Some(_) => Ok(()),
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
        if self.state.retried.get(&decision.id).is_some_and(|state| state == "pending") {
            return Ok(true);
        }
        if self.state.reported.contains_key(&decision.id) {
            return Ok(true);
        }
        let retry_accepted = self.state.retried.get(&decision.id).is_some_and(|state| state == "accepted");
        if retry_accepted {
            log(format_args!("{id}: retried, {failure}"));
            return Ok(true);
        }
        if decision.can_retry == Some(true) && !self.state.retried.contains_key(&decision.id) {
            self.state.retried.insert(decision.id.clone(), "pending".to_owned());
            self.persist()?;
            match self.io.post::<Value>(
                &path(project_id, &format!("/decisions/{}/retry", decision.id)),
                None,
            ) {
                Ok(_) => {
                    self.state.retried.insert(decision.id.clone(), "accepted".to_owned());
                    self.persist()?;
                    log(format_args!("{id}: retried, {failure}"));
                    return Ok(false);
                }
                Err(error) if HttpFailure::definitely_refused(&error) => {
                    self.state.retried.insert(decision.id.clone(), "refused".to_owned());
                    self.persist()?;
                    log(format_args!(
                        "{id}: retry refused, {failure}: {}",
                        first_line(&error.to_string())
                    ));
                }
                Err(error) => {
                    log(format_args!(
                        "{id}: retry acknowledgement unknown, {failure}: {}; keeping durable retry intent",
                        first_line(&error.to_string())
                    ));
                    return Ok(true);
                }
            }
        }
        if self.state.retried.get(&decision.id).is_some_and(|state| state == "accepted") {
            return Ok(true);
        }
        if !self.state.reported.contains_key(&decision.id) {
            self.state.reported.insert(decision.id.clone(), "in_flight".to_owned());
            self.persist()?;
            if let Err(error) = self.write(&["comments", "add", id, &format!(
                "Factory card \"{}\" is parked after retry decision {}: its {failure} and Factory will not run it again ({}). A person must restart or cancel the card.",
                card.title, decision.id, prefix(decision.last_error.as_deref().unwrap_or_default(), 300)
            )]) {
                if HttpFailure::definitely_refused(&error) {
                    self.state.reported.shift_remove(&decision.id);
                    self.persist()?;
                    log(format_args!("{id}: parking report was rejected before effect: {}", first_line(&error.to_string())));
                } else {
                    log(format_args!("{id}: parking report acknowledgement unknown: {}; stable decision {} remains durably parked", first_line(&error.to_string()), decision.id));
                }
                return Ok(true);
            }
            self.state.reported.insert(decision.id.clone(), now());
            self.persist()?;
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

fn settlement_key(card_id: &str) -> String {
    format!("settlement:{card_id}")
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
