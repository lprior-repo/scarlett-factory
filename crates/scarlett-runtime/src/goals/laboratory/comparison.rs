use super::{Conflict, Decision, Invalid, Json, Kind, LabError, Observation, Protocol, Value, json};
use super::protocol::Cache;
use serde::Serialize;

#[derive(Debug,Serialize,Clone,Copy,PartialEq)]
#[serde(rename_all="snake_case")]
pub(super) enum Verdict { Confirmed, Partial, Refuted, Inconclusive }

#[derive(Debug,Serialize)]
#[serde(rename_all="camelCase")]
pub(super) struct Analysis {
    pub stopped: bool, pub complete: bool, pub verdict: Verdict, pub winner: Option<String>,
    pub adverse: usize, pub spent: i64, pub remaining: i64, pub count: usize, pub scheduled: usize,
    pub comparisons: Vec<Comparison>,
}

#[derive(Debug,Serialize)]
#[serde(rename_all="camelCase")]
pub(super) struct Comparison {
    arm: &'static str, cache: Cache, cases: usize, mean_gain: f64, low: f64, high: f64,
    clauses_per_dollar: Option<f64>, clauses_per_hour: Option<f64>, defects: u64,
    disagreements: u64, holdouts: u64, owner_minutes: u64, compiler_ms: u64, verification_ms: u64,
}

pub(super) fn active<'a>(p: &'a Protocol, decision: Option<&'a Value>, live: &[Value]) -> &'a str {
    if let Some(d) = decision && d["decision"]=="keep" && !live.iter().any(|v| v["decision"]=="roll_back")
        && let Some(winner) = d["winner"].as_str() {
        return if winner=="candidate" { &p.intervention } else { winner };
    }
    &p.incumbent
}

fn comparison(p: &Protocol, rows: &[Json<Observation>], arm: &'static str, cache: Cache) -> Option<Comparison> {
    let mut gains = Vec::new();
    let mut totals = [0_u64;9];
    for case in rows.chunks_exact(p.repeats*2*p.arms().len()) {
        let mut gain = 0.0;
        for block in case.chunks_exact(p.arms().len()).filter(|b| b.first().is_some_and(|r| r.cache==cache)) {
            let base = block.iter().find(|r| r.arm=="current")?;
            let sample = block.iter().find(|r| r.arm==arm)?;
            gain += sample.score(p)? - base.score(p)?;
            let measures = [u64::from(sample.clauses),u64::try_from(sample.cost).ok()?,u64::from(sample.elapsed_ms),
                u64::from(sample.defects),u64::from(sample.disagreements),u64::from(sample.holdouts),u64::from(sample.owner_minutes),
                u64::from(sample.compiler_ms),u64::from(sample.verification_ms)];
            for (total,value) in totals.iter_mut().zip(measures) { *total = total.checked_add(value)?; }
        }
        gains.push(gain/p.repeats as f64);
    }
    if gains.is_empty() { return None; }
    let n = gains.len() as f64;
    let mean_gain = gains.iter().sum::<f64>()/n;
    let variance = gains.iter().map(|v| (v-mean_gain).powi(2)).sum::<f64>()/(n-1.0).max(1.0);
    let half_width = 2.0*(variance/n).sqrt();
    let [clauses,cost,elapsed,defects,disagreements,holdouts,owner_minutes,compiler_ms,verification_ms] = totals;
    Some(Comparison { arm,cache,cases:gains.len(),mean_gain,low:mean_gain-half_width,high:mean_gain+half_width,
        clauses_per_dollar:(cost>0).then(|| clauses as f64*1e6/cost as f64),
        clauses_per_hour:(elapsed>0).then(|| clauses as f64*3.6e6/elapsed as f64),
        defects,disagreements,holdouts,owner_minutes,compiler_ms,verification_ms })
}

pub(super) fn analyze(p: &Protocol, rows: &[Json<Observation>]) -> Result<Analysis,LabError> {
    if rows.len()>p.slots() { return Err(Invalid("Observation limit exceeded")); }
    let spent = rows.iter().try_fold(0_i64,|sum,o| sum.checked_add(o.cost)).ok_or(Invalid("Cost overflow"))?;
    let adverse = rows.iter().filter(|o| !o.safe(p)).count();
    let complete = rows.len()==p.slots();
    let stopped = spent>=p.budget || adverse>0 || complete;
    let comparisons: Vec<_> = p.arms().iter().flat_map(|arm| [Cache::Cold,Cache::Warm].into_iter()
        .filter_map(move |cache| comparison(p,rows,arm,cache))).collect();
    let best = if complete && adverse==0 { choose(p,&comparisons) } else { None };
    let verdict = if adverse>0 || spent>p.budget { Verdict::Refuted }
        else if !complete { Verdict::Inconclusive }
        else if best.is_some() { Verdict::Confirmed }
        else if comparisons.iter().any(|v| v.low>p.noise) { Verdict::Partial }
        else if comparisons.iter().any(|v| v.high < -p.noise) { Verdict::Refuted }
        else { Verdict::Inconclusive };
    Ok(Analysis { stopped,complete,verdict,winner:best.map(str::to_owned),adverse,spent,remaining:p.budget-spent,
        count:rows.len(),scheduled:p.slots(),comparisons })
}

fn choose(p:&Protocol, summaries:&[Comparison]) -> Option<&'static str> {
    let mut best = None;
    let mut bound = 0.0;
    for &arm in p.arms().iter().skip(1) {
        let mut lower = f64::INFINITY;
        let mut passed = 0;
        for v in summaries.iter().filter(|v| v.arm==arm) {
            let base = summaries.iter().find(|b| b.cache==v.cache && b.arm=="current")?;
            if v.low<=p.noise || v.cases!=p.workload.len() { continue; }
            if p.kind==Kind::Removal {
                let Some(candidate_cost) = v.clauses_per_dollar else { continue };
                let Some(incumbent_cost) = base.clauses_per_dollar else { continue };
                if candidate_cost < incumbent_cost { continue; }
            }
            lower = lower.min(v.low);
            passed += 1;
        }
        if passed==2 && (p.kind==Kind::Removal || lower>bound) { best=Some(arm); bound=lower; }
    }
    best
}

impl Analysis {
    pub(super) fn decision(&self, p:&Protocol, choice:Decision, reason:&str, owner:&str) -> Result<Value,LabError> {
        if reason.trim().is_empty() || reason.len()>1024 || owner.trim().is_empty() { return Err(Invalid("Owner decision requires a bounded reason")); }
        if choice==Decision::Keep && (self.verdict!=Verdict::Confirmed || self.winner.is_none() || p.kind==Kind::Tuning) {
            return Err(Conflict("Keep requires a conclusive protected win in both cache states with all guarantees intact"));
        }
        Ok(json!({"decision":if choice==Decision::Keep {"keep"} else {"roll_back"},"verdict":self.verdict,"winner":self.winner,
            "adverse":self.adverse,"spent":self.spent,"count":self.count,"reason":reason,"owner":owner,"complete":self.complete,
            "incumbent":p.incumbent,"rollback":p.rollback,"level":if p.kind==Kind::Removal {2} else {1},"comparisons":self.comparisons}))
    }
}
