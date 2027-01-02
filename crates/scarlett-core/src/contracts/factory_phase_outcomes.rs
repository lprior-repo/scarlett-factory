use std::borrow::Cow;

use chrono::{DateTime, NaiveDate};
use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPhaseOutcome<'a> {
    pub outcome: &'a str,
    pub label: &'a str,
    pub to: &'a str,
    pub reason: Cow<'a, str>,
    pub at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_tool: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub struct Outcome<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub to: &'a str,
}

pub fn pending_phase_outcome<'a>(
    phases: &'a Map<String, Value>,
    card: &'a Value,
) -> Option<PendingPhaseOutcome<'a>> {
    let [stage] = card.get("stages")?.as_array()?.as_slice() else {
        return None;
    };
    let stage = stage.as_str()?;
    let phase = phases.get(stage)?;
    if phase.get("kind")?.as_str()? != "working" {
        return None;
    }
    let history = card.get("stageHistory")?.as_array()?;
    let entered = history
        .iter()
        .rev()
        .find(|visit| field(visit, "stage") == Some(stage) && visit.get("exitedAt").is_none())?;
    let entered_at = iso_millis(field(entered, "enteredAt")?)?;
    let metadata = card.get("metadata")?;
    let reported = metadata
        .get("phaseOutcome")
        .and_then(|value| reported(value, stage, entered_at));
    let exit_tool = match phase.get("exitTool") {
        Some(exit_tool) => exit_tool,
        None => &Value::Null,
    };
    let exit = field(exit_tool, "id")
        .or_else(|| exit_tool.as_str())
        .zip(metadata.get("phaseExit"))
        .and_then(|(tool, stamp)| {
            exit_stamp(stamp, stage, tool, entered_at).map(|(at, date)| (tool, at, date))
        });
    let mut outcomes = phase_outcomes(phases, phase, stage);
    if let Some(report) =
        reported.filter(|report| exit.is_none_or(|(_, _, date)| report.date >= date))
    {
        let declared = outcomes.find(|outcome| outcome.key == report.outcome);
        let (outcome, label, to) = if report.verdict {
            (
                report.outcome,
                declared.map_or(report.outcome, |outcome| outcome.label),
                report.to,
            )
        } else {
            let outcome = declared?;
            (outcome.key, outcome.label, outcome.to)
        };
        return Some(PendingPhaseOutcome {
            outcome,
            label,
            to,
            reason: Cow::Borrowed(report.reason),
            at: report.at,
            exit_tool: None,
        });
    }
    let (tool, at, _) = exit?;
    let picked = exit_outcome(phases, outcomes)?;
    Some(PendingPhaseOutcome {
        outcome: picked.key,
        label: picked.label,
        to: picked.to,
        reason: Cow::Owned(format!("{tool} succeeded.")),
        at,
        exit_tool: Some(tool),
    })
}

pub fn phase_outcomes<'a>(
    phases: &'a Map<String, Value>,
    phase: &'a Value,
    stage: &'a str,
) -> impl Iterator<Item = Outcome<'a>> {
    let declared = phase.get("outcomes").and_then(Value::as_array);
    let source = declared.or_else(|| phase.get("nextPhases").and_then(Value::as_array));
    source.into_iter().flatten().filter_map(move |entry| {
        if declared.is_some() {
            return Some(Outcome {
                key: field(entry, "key")?,
                label: field(entry, "label")?,
                to: field(entry, "to")?,
            });
        }
        let to = entry.as_str()?;
        (to != stage).then(|| Outcome {
            key: to,
            label: match phases.get(to).and_then(|phase| field(phase, "name")) {
                Some(name) => name,
                None => to,
            },
            to,
        })
    })
}

fn exit_outcome<'a>(
    phases: &Map<String, Value>,
    outcomes: impl Iterator<Item = Outcome<'a>>,
) -> Option<Outcome<'a>> {
    let mut working = None;
    let mut multiple_working = false;
    for outcome in outcomes {
        if outcome.key == "advance" {
            return Some(outcome);
        }
        if phases
            .get(outcome.to)
            .and_then(|phase| field(phase, "kind"))
            == Some("working")
        {
            multiple_working |= working.replace(outcome).is_some();
        }
    }
    working.filter(|_| !multiple_working)
}

struct Report<'a> {
    outcome: &'a str,
    to: &'a str,
    reason: &'a str,
    at: &'a str,
    date: i64,
    verdict: bool,
}

fn reported<'a>(value: &'a Value, stage: &str, entered: i64) -> Option<Report<'a>> {
    if field(value, "phase")? != stage {
        return None;
    }
    field(value, "bindingId")?;
    let at = field(value, "at")?;
    let date = iso_millis(at)?;
    (date >= entered).then_some(Report {
        outcome: field(value, "outcome")?,
        to: field(value, "to")?,
        reason: field(value, "reason")?,
        at,
        date,
        verdict: field(value, "source")? == "verdict",
    })
}

fn exit_stamp<'a>(
    value: &'a Value,
    stage: &str,
    tool: &str,
    entered: i64,
) -> Option<(&'a str, i64)> {
    if field(value, "phase")? != stage || field(value, "tool")? != tool {
        return None;
    }
    let at = field(value, "at")?;
    let date = iso_millis(at)?;
    (date >= entered).then_some((at, date))
}

fn field<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name)?.as_str()
}

fn iso_millis(date: &str) -> Option<i64> {
    if let Ok(date) = DateTime::parse_from_rfc3339(date) {
        return Some(date.timestamp_millis());
    }
    let day = match NaiveDate::parse_from_str(date, "%Y-%m-%d") {
        Ok(day) => day,
        Err(_) => return None,
    };
    let midnight = match day.and_hms_opt(0, 0, 0) {
        Some(midnight) => midnight,
        None => return None,
    };
    Some(midnight.and_utc().timestamp_millis())
}
