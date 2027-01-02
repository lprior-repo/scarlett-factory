use crate::contract_clauses::{ClauseContract, ClauseKind, ContractClause, ContractState};
use crate::contracts::open_decisions::{self, DecisionKind};
use crate::goals::{ExecutableSpec, SpecKind, SpecThreshold};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const MAX_TASKS: usize = 16;
pub const MAX_TEXT: usize = 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Goal, Never, Failure, Workload, Hardware, Spending, Evidence, Counterexample, Tradeoff,
}

pub const QUESTIONS: [(Topic, &str, &str); 9] = [
    (Topic::Goal, "Goal", "Who benefits? What observable change would settle whether they got what they wanted?"),
    (Topic::Never, "Never", "What must never happen, even on a retry?"),
    (Topic::Failure, "Failure", "What does failure look like and how should we recover?"),
    (Topic::Workload, "Workload", "Which workload, scale and worst case matter?"),
    (Topic::Hardware, "Hardware", "Which hardware and capacity limits must we respect?"),
    (Topic::Spending, "Spending", "What spending ceiling and authority limits apply? This cannot grant more authority."),
    (Topic::Evidence, "Evidence", "What evidence would convince you the change works?"),
    (Topic::Counterexample, "Counterexample", "Give one conflict or failure scenario that could meet the literal goal but disappoint you."),
    (Topic::Tradeoff, "Decision", "In that scenario, which requirement wins and what tradeoff are you accepting?"),
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub answers: std::collections::BTreeMap<Topic, String>,
    pub private_notes: String,
    pub tasks: Vec<Task>,
    pub unattended: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub requirement: String,
    pub package: String,
    pub test: String,
    pub depends_on: Vec<u32>,
    pub choice: Option<Choice>,
    pub objective: String,
    pub key_result: String,
    pub expected_delta: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Routine, #[default] Behavior, Api, Budget, Irreversible, Authority, Intent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub kind: DecisionKind,
    pub question: String,
    pub default: String,
    pub effect: Effect,
}

impl Default for Choice {
    fn default() -> Self {
        Self { kind: DecisionKind::Unspecified, question: String::new(), default: String::new(), effect: Effect::Behavior }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Specification {
    pub contract: ClauseContract,
    pub work: Vec<Bead>,
    pub unattended: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Bead {
    pub clause: u32,
    pub check: ExecutableSpec,
    pub depends_on: Vec<u32>,
    pub choice: Option<Choice>,
    pub objective: String,
    pub key_result: String,
    pub expected_delta: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Save { id: String, revision: i32, draft: Draft },
    Review { id: String, revision: i32, draft: Draft },
    Approve { id: String, revision: i32 },
    Answer { id: String, revision: i32, decision: String, answer: String },
    Discover { id: String, revision: i32, clause: u32, choice: Choice },
    Ask { topic: Inquiry },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Inquiry { Changes, Blocked, Needed }

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Conversation {
    pub sessions: Vec<Session>,
    pub messages: Vec<Message>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Message {
    pub id: String,
    pub topic: Inquiry,
    pub at: String,
    pub links: Vec<Update>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Update {
    pub project: String,
    pub card: String,
    pub title: String,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Session {
    pub id: String,
    pub revision: i32,
    pub draft: Draft,
    pub readback: Option<Specification>,
    pub links: Vec<Link>,
    pub decisions: Vec<Decision>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Link {
    pub clause: u32,
    pub card: String,
    pub work_item: String,
    pub waiting: bool,
    pub merged: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Decision {
    pub id: String,
    pub clause: u32,
    pub choice: Choice,
    pub resolution: Resolution,
    pub escape: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Resolution {
    NeedsOwner,
    Answered { number: u32, answer: String },
    Defaulted { number: u32, answer: String },
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(pub &'static str);

fn required(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= MAX_TEXT && !value.contains('\0')
}

impl Choice {
    pub fn records(&self, id: &str, card: &str, prior: &Value, answer: Option<&str>) -> Result<Value, Invalid> {
        if self.question.contains('\0') || self.default.contains('\0') || self.question.len() > 2000 || self.default.len() > 2000 {
            return Err(Invalid("Provide a question and default of 1–500 characters each."));
        }
        let consequences = json!({
            "observableBehavior": matches!(self.effect, Effect::Behavior | Effect::Intent | Effect::Authority),
            "publicApi": self.effect == Effect::Api,
            "budget": self.effect == Effect::Budget,
            "costlyToReverse": self.effect == Effect::Irreversible,
        });
        let submitted = json!([{"id":id, "kind":self.kind, "question":self.question,
            "default":self.default, "consequences":consequences}]);
        let decisions = open_decisions::parse_submission(&submitted)
            .map_err(|_| Invalid("Provide a question and default of 1–500 characters each."))?;
        let pending = open_decisions::pending_records(&decisions, Some((card, prior)))
            .map_err(|_| Invalid("This question is already recorded or the contract is full."))?;
        if open_decisions::needs_owner(&decisions) && answer.is_none() {
            let mut update = open_decisions::contract_update(card, prior, &[]).map_err(|_| Invalid("Invalid decision history."))?;
            update["openDecisions"].as_array_mut().ok_or(Invalid("Missing decision list."))?.extend(pending);
            return Ok(update);
        }
        let answers = answer.map(|text| json!({(id):text}));
        if answer.is_some_and(|text| !required(text)) || answers.as_ref().is_some_and(|a| !open_decisions::valid_answers(a)) {
            return Err(Invalid("An explicit answer of 1–1000 characters is required."));
        }
        let settled = open_decisions::settle(decisions, answers.as_ref()).map_err(|_| Invalid("Invalid decision answer."))?;
        open_decisions::contract_update(card, prior, &settled).map_err(|_| Invalid("Invalid decision history."))
    }
}

impl Draft {
    pub fn bounded(&self) -> Result<(), Invalid> {
        if self.private_notes.len() > 8192 || self.private_notes.contains('\0') || self.tasks.len() > MAX_TASKS
            || self.answers.values().any(|v| v.len() > MAX_TEXT || v.contains('\0'))
            || self.tasks.iter().any(|t| t.depends_on.len() > MAX_TASKS
                || [&t.requirement, &t.package, &t.test, &t.objective, &t.key_result, &t.expected_delta]
                    .iter().any(|s| s.len() > MAX_TEXT || s.contains('\0'))
                || t.choice.as_ref().is_some_and(|c| c.question.len() > 2000 || c.default.len() > 2000
                    || c.question.contains('\0') || c.default.contains('\0'))) {
            return Err(Invalid("Interview is too large. Use up to 16 work items and 1024 bytes per answer."));
        }
        Ok(())
    }

    pub fn review(&self) -> Result<Specification, Invalid> {
        self.bounded()?;
        if self.tasks.is_empty() { return Err(Invalid("Add work with an executable acceptance check.")); }
        let mut contract = ClauseContract { version: 1, state: ContractState::Draft, clauses: Vec::new() };
        let mut work = Vec::with_capacity(self.tasks.len());
        let mut seen = BTreeSet::new();
        for task in &self.tasks {
            let clause = append(&mut contract, task.requirement.trim().to_owned())?;
            if !seen.insert(task.requirement.trim().to_ascii_lowercase()) {
                return Err(Invalid("Describe each work item only once."));
            }
            work.push(task.bead(clause)?);
        }
        for (topic, label, question) in QUESTIONS {
            let answer = self.answers.get(&topic).filter(|text| required(text)).ok_or(Invalid(question))?;
            append(&mut contract, format!("{label}: {}", answer.trim()))?;
        }
        contract.validate().map_err(Invalid)?;
        Ok(Specification { contract, work, unattended: self.unattended })
    }
}

impl Task {
    fn bead(&self, clause: u32) -> Result<Bead, Invalid> {
        let mut parents = BTreeSet::new();
        if self.depends_on.iter().any(|&n| n == 0 || n >= clause || !parents.insert(n)) {
            return Err(Invalid("Dependencies must be distinct earlier work items."));
        }
        let check = ExecutableSpec { kind: SpecKind::PropertyTest, package: self.package.trim().into(),
            target: self.test.trim().into(), threshold: SpecThreshold::Pass };
        if !check.accepts(true, None) || !check.package.starts_with(|c: char| c.is_ascii_alphanumeric())
            || check.package.contains(':') || !check.target.split("::").all(|part| {
                part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            }) {
            return Err(Invalid("Use a Rust package and a fully qualified test name, not a shell command."));
        }
        if let Some(choice) = &self.choice { choice.records("review", "review", &Value::Null, None)?; }
        let expected_delta = if self.objective.is_empty() && self.key_result.is_empty() && self.expected_delta.is_empty() {
            None
        } else {
            if !required(&self.objective) || !required(&self.key_result) { return Err(Invalid("Choose both a goal and key result.")); }
            Some(self.expected_delta.parse::<f64>().ok().filter(|v| v.is_finite() && *v != 0.0)
                .ok_or(Invalid("Expected movement must be a nonzero number."))?)
        };
        Ok(Bead { clause, check, depends_on: self.depends_on.clone(), choice: self.choice.clone(),
            objective: self.objective.clone(), key_result: self.key_result.clone(), expected_delta })
    }
}

pub fn append(contract: &mut ClauseContract, requirement: String) -> Result<u32, Invalid> {
    let number = u32::try_from(contract.clauses.len()).ok().and_then(|n| n.checked_add(1))
        .filter(|n| *n <= 256).ok_or(Invalid("Too many clauses."))?;
    if requirement.trim().is_empty() || requirement.len() > 4096 {
        return Err(Invalid("Give each clause a bounded, nonempty requirement."));
    }
    contract.clauses.push(ContractClause { number, requirement, kind: ClauseKind::Behavior });
    Ok(number)
}

#[cfg(test)]
mod tests;
