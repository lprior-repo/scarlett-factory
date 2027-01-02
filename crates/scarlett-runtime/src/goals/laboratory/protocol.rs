use super::{Conflict, Invalid, Json, LabError, Uuid};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone,Copy,Debug,Serialize,Deserialize,PartialEq)]
#[serde(rename_all="snake_case")]
pub enum Kind { Tuning, Hill, Factorial, Removal, Rule }

#[derive(Clone,Copy,Debug,Serialize,Deserialize,PartialEq)]
#[serde(rename_all="snake_case")]
pub enum Metric { Higher, Lower, ClausesPerDollar, NetInference }

#[derive(Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Protocol {
    pub kind: Kind,
    pub claim: String,
    pub constraint: String,
    pub workload: Vec<String>,
    pub incumbent: String,
    pub intervention: String,
    pub evaluator: String,
    pub primary: String,
    pub metric: Metric,
    pub guards: BTreeMap<String,f64>,
    pub budget: i64,
    pub repeats: usize,
    pub noise: f64,
    pub rollback: String,
    pub removal_reason: Option<String>,
    pub trigger: Option<Trigger>,
    pub retrieval: Option<String>,
    pub tier: Option<String>,
}

#[derive(Debug,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub enum Trigger { Quarterly, BetterModel, PriceDrop }

#[derive(Debug,Serialize,Deserialize,PartialEq,Clone,Copy)]
#[serde(rename_all="snake_case")]
pub enum Cache { Cold, Warm }

#[derive(Debug,Serialize)]
pub struct Slot<'a> { pub ordinal: usize, pub case: &'a str, pub arm: &'static str, pub cache: Cache, pub repeat: usize }

pub(super) fn text(v: &str) -> bool { !v.is_empty() && v.len()<=256 && v.trim()==v && !v.chars().any(char::is_control) }

impl Protocol {
    pub(super) fn arms(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::Removal => &["current","no_planner","no_decomposition","no_model_review","no_skills","one_agent"],
            Kind::Factorial => &["current","retrieval","tier","both"],
            _ => &["current","candidate"],
        }
    }

    pub(super) fn validate(&self) -> Result<(),LabError> {
        if ![&self.claim,&self.constraint,&self.incumbent,&self.intervention,&self.evaluator,&self.primary,&self.rollback]
            .into_iter().all(|v| text(v)) || self.incumbent==self.intervention || !(1..=1_000_000_000_000).contains(&self.budget)
            || !(2..=8).contains(&self.repeats) || !(2..=32).contains(&self.workload.len()) || self.slots()>512
            || !(0.0..=1e18).contains(&self.noise) || !(1..=8).contains(&self.guards.len())
            || !self.guards.iter().all(|(k,v)| text(k) && k.len()<=64 && v.is_finite()) {
            return Err(Invalid("Freeze a distinct change, evaluator, guardrail maxima, budget, 2–8 repeats, ≥2 cases and at most 512 observations"));
        }
        let mut cases = BTreeSet::new();
        if !self.workload.iter().all(|c| text(c) && c.len()<=128 && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._:".contains(&b)) && cases.insert(c)) {
            return Err(Invalid("Workload needs distinct lowercase case IDs"));
        }
        if self.kind==Kind::Removal && (self.metric!=Metric::ClausesPerDollar || self.trigger.is_none() || !self.removal_reason.as_deref().is_some_and(text)) {
            return Err(Invalid("Removal requires the recorded reason, trigger and clauses per dollar"));
        }
        if self.kind==Kind::Factorial && (!self.retrieval.as_deref().is_some_and(text) || !self.tier.as_deref().is_some_and(text)) {
            return Err(Invalid("Name the retrieval and model tier changes separately"));
        }
        if self.kind==Kind::Rule && self.metric!=Metric::NetInference { return Err(Invalid("Rules measure net avoided inference")); }
        Ok(())
    }

    pub(super) fn slots(&self) -> usize { self.workload.len().saturating_mul(self.repeats).saturating_mul(self.arms().len()).saturating_mul(2) }

    pub(super) fn slot(&self, id: Uuid, ordinal: usize) -> Option<Slot<'_>> {
        if ordinal>=self.slots() { return None; }
        let n = self.arms().len();
        let pair = ordinal / n;
        let repeat = (pair/2) % self.repeats;
        let case = self.workload.get((pair/2)/self.repeats)?;
        let seed = id.as_bytes().get(pair % 16)?;
        let position = (ordinal % n + usize::from(*seed) + repeat) % n;
        let arm = *self.arms().get(position)?;
        Some(Slot { ordinal, case, arm, cache: if pair%2==0 { Cache::Cold } else { Cache::Warm }, repeat })
    }

    pub(super) fn check_next(&self, id: Uuid, prior: &[Json<Observation>], o: &Observation) -> Result<(), LabError> {
        let slot = self.slot(id,prior.len()).ok_or(Conflict("Stopping rule reached"))?;
        if slot.ordinal!=o.ordinal || slot.case!=o.case || slot.arm!=o.arm || slot.cache!=o.cache {
            return Err(Conflict("Evidence does not match the next scheduled run"));
        }
        o.validate(self)?;
        let spent = prior.iter().try_fold(0_i64,|sum,r| sum.checked_add(r.cost)).ok_or(Invalid("Cost overflow"))?;
        if spent>=self.budget || prior.iter().any(|r| !r.safe(self)) { return Err(Conflict("Budget, failure or guardrail stop reached")); }
        if !o.cost.checked_add(spent).is_some_and(|v| v<=self.budget) { return Err(Conflict("Run exceeds the registered ceiling")); }
        let first = prior.len() - prior.len()%self.arms().len();
        if let Some(base) = prior.get(first) && (base.hardware!=o.hardware || base.policy!=o.policy) {
            return Err(Invalid("Hardware and evaluator policy must match within each pair"));
        }
        Ok(())
    }
}

#[derive(Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Observation {
    pub ordinal: usize,
    pub case: String,
    pub arm: String,
    pub cache: Cache,
    pub run: Uuid,
    pub model: String,
    pub hardware: String,
    pub policy: String,
    pub evidence: String,
    pub value: Option<f64>,
    pub failure: Option<String>,
    pub guards: BTreeMap<String,f64>,
    pub cost: i64,
    pub compiler_ms: u32,
    pub verification_ms: u32,
    pub elapsed_ms: u32,
    pub clauses: u32,
    pub defects: u32,
    pub disagreements: u32,
    pub holdouts: u32,
    pub owner_minutes: u32,
    pub guarantees: bool,
    pub avoided: Option<i64>,
    pub maintenance: Option<i64>,
    pub verification_cost: Option<i64>,
}

impl Observation {
    pub(super) fn validate(&self, p: &Protocol) -> Result<(), LabError> {
        if ![&self.case,&self.model,&self.hardware,&self.policy,&self.evidence].into_iter().all(|v| text(v)) || self.run.is_nil()
            || self.policy!=p.evaluator || !(0..=1_000_000_000_000).contains(&self.cost) || self.elapsed_ms==0
            || self.disagreements>self.holdouts || self.failure.as_deref().is_some_and(|f| !text(f))
            || self.value.is_some_and(|v| v.abs()>1e18 || !v.is_finite()) || !self.guards.keys().eq(p.guards.keys())
            || !self.guards.values().all(|v| v.is_finite()) {
            return Err(Invalid("Supply bounded run identity, evaluator, measurements and all registered guardrails"));
        }
        if self.failure.is_none() && (self.score(p).is_none() || self.holdouts==0 || self.clauses==0) {
            return Err(Invalid("Successful evidence needs a metric, verified clauses and holdouts"));
        }
        Ok(())
    }

    pub(super) fn safe(&self, p: &Protocol) -> bool {
        self.guarantees && self.failure.is_none() && self.disagreements==0 && self.defects==0 && self.holdouts>0
            && self.guards.iter().all(|(k,v)| p.guards.get(k).is_some_and(|limit| v<=limit))
    }

    pub(super) fn score(&self, p: &Protocol) -> Option<f64> {
        match p.metric {
            Metric::Higher => self.value,
            Metric::Lower => self.value.map(|v| -v),
            Metric::ClausesPerDollar => (self.cost>0).then(|| f64::from(self.clauses)*1e6/self.cost as f64),
            Metric::NetInference => {
                let amounts = [self.avoided?,self.maintenance?,self.verification_cost?];
                if !amounts.iter().all(|v| (0..=1_000_000_000_000).contains(v)) { return None; }
                let [saved, maintenance, verify] = amounts;
                Some((saved-maintenance-verify-self.cost) as f64)
            }
        }
    }
}
