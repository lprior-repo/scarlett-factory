use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Measure, before, due};
use chrono::{Datelike, NaiveDate, TimeZone, Timelike};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCadence {
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Quarterly,
}

impl ReviewCadence {
    pub const ALL: [Self; 5] = [Self::Hourly, Self::Daily, Self::Weekly, Self::Monthly, Self::Quarterly];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Hourly => "hourly",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
            Self::Quarterly => "quarterly",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Hourly => "Hourly",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
            Self::Monthly => "Monthly",
            Self::Quarterly => "Quarterly",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalState {
    Clear,
    Warning,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewNumber {
    pub label: String,
    pub value: Option<f64>,
    pub previous: Option<f64>,
    pub change: Option<f64>,
    pub unit: String,
}

impl ReviewNumber {
    pub fn from_measure(label: &str, measure: Measure, unit: &str) -> Self {
        Self {
            label: label.to_owned(),
            value: measure.value,
            previous: measure.previous,
            change: measure.value.zip(measure.previous).map(|(value, previous)| value - previous),
            unit: unit.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AntiPatternSignal {
    pub id: String,
    pub label: String,
    pub state: SignalState,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDecision {
    pub id: String,
    pub prompt: String,
    pub options: Vec<String>,
    pub recorded: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CadenceReview {
    pub cadence: ReviewCadence,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub numbers: Vec<ReviewNumber>,
    pub findings: Vec<String>,
    pub decisions: Vec<ReviewDecision>,
}

pub type Bounds = (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>);

pub fn bounds<Z: TimeZone>(cadence: ReviewCadence, date: NaiveDate, at: DateTime<Utc>, zone: &Z) -> Option<Bounds> {
    use ReviewCadence::*;
    let (previous, start, end) = match cadence {
        Hourly => {
            let local = at.with_timezone(zone);
            let elapsed = chrono::Duration::minutes(i64::from(local.minute()))
                + chrono::Duration::seconds(i64::from(local.second()))
                + chrono::Duration::nanoseconds(i64::from(local.nanosecond()));
            let end = at.checked_sub_signed(elapsed)?;
            let start = end.checked_sub_signed(chrono::Duration::hours(1))?;
            return Some((start.checked_sub_signed(chrono::Duration::hours(1))?, start, end));
        }
        Daily => (before(date, 2), before(date, 1), date),
        Weekly => {
            let end = before(date, u64::from(date.weekday().num_days_from_monday()));
            (before(end, 14), before(end, 7), end)
        }
        Monthly | Quarterly => {
            let step = if cadence == Monthly { 1 } else { 3 };
            let end = NaiveDate::from_ymd_opt(date.year(), date.month0() / step * step + 1, 1)?;
            let months = chrono::Months::new(step);
            let start = end.checked_sub_months(months)?;
            (start.checked_sub_months(months)?, start, end)
        }
    };
    (previous < start && start < end).then(|| (due(previous, zone), due(start, zone), due(end, zone)))
}

pub fn default_decisions(cadence: ReviewCadence) -> Vec<ReviewDecision> {
    use ReviewCadence::*;
    let prompts: &[(&str, &str, &[&str])] = match cadence {
        Hourly => &[("audit", "Respond to red main, stalls or budget burn?", &["continue", "stop_line", "pause_goal", "alert_owner"])],
        Daily => &[("budget", "Escalations over budget", &["approve", "decline", "defer"]),
                  ("aging", "Aged work", &["drop", "relink", "keep"])],
        Weekly => &[("constraint", "Attack the largest recorded wait?", &["attack_constraint", "investigate", "keep"]),
                   ("experiments", "Improvement funding", &["fund", "keep", "change", "roll_back"]),
                   ("cuts", "Work to cut", &["cut", "rescope", "keep"])],
        Monthly => &[("goals", "Objectives and key results (up to five each)", &["keep", "reset"]),
                    ("budget", "Budget", &["keep", "reset"]),
                    ("improvement", "Improvement share", &["keep", "increase", "decrease"]),
                    ("domain", "Product domain", &["keep", "change_domain"])],
        Quarterly => &[("strategy", "Does the strategy fit historical capacity?", &["keep", "rescope", "retire", "add"]),
                      ("lanes", "Lanes", &["keep", "retire", "add"]),
                      ("models", "Models", &["keep", "retire", "add"]),
                      ("products", "Products", &["keep", "start", "graduate", "wind_down"])],
    };
    prompts.iter().map(|(id, prompt, options)| ReviewDecision {
        id: (*id).to_owned(), prompt: (*prompt).to_owned(),
        options: options.iter().copied().map(str::to_owned).collect(), recorded: None,
    }).collect()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordDecision {
    pub cadence: ReviewCadence,
    pub review_from: DateTime<Utc>,
    pub review_to: DateTime<Utc>,
    pub decision_id: String,
    pub decision: String,
}

impl RecordDecision {
    pub fn valid<Z: TimeZone>(&self, now: DateTime<Utc>, zone: &Z) -> bool {
        let date = self.review_to.with_timezone(zone).date_naive();
        self.review_to <= now && bounds(self.cadence, date, self.review_to, zone)
            .is_some_and(|(_, from, to)| (from,to) == (self.review_from,self.review_to))
            && default_decisions(self.cadence).iter().any(|item| {
                item.id == self.decision_id && item.options.contains(&self.decision)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ReviewCadence::*;

    #[test]
    fn completed_periods_and_previous_change() -> Result<(), Box<dyn std::error::Error>> {
        let at: DateTime<Utc> = "2027-01-02T19:32:13Z".parse()?;
        for (kind,start,end) in [
            (Hourly,"2027-01-02T18:00:00Z","2027-01-02T19:00:00Z"),
            (Daily,"2027-01-01T08:00:00Z","2027-01-02T08:00:00Z"),
            (Weekly,"2026-12-21T08:00:00Z","2026-12-28T08:00:00Z"),
            (Monthly,"2026-12-01T08:00:00Z","2027-01-01T08:00:00Z"),
            (Quarterly,"2026-10-01T08:00:00Z","2027-01-01T08:00:00Z"),
        ] {
            let (_,from,to) = bounds(kind, at.date_naive(), at, &Utc).ok_or("no window")?;
            assert_eq!((from,to),(start.parse()?,end.parse()?));
        }
        let number = |old| ReviewNumber::from_measure("Merged", Measure::of(&[old,Some(3.0)]), "cards");
        assert_eq!(number(Some(5.0)).change, Some(-2.0));
        assert_eq!(number(None).change, None);
        Ok(())
    }

    #[test]
    fn only_listed_questions_and_closed_windows_can_be_recorded() -> Result<(), chrono::ParseError> {
        let mut input = RecordDecision { cadence: Weekly, review_from: "2026-12-21T08:00:00Z".parse()?,
            review_to: "2026-12-28T08:00:00Z".parse()?, decision_id: "cuts".into(), decision: "rescope".into() };
        assert!(input.valid(input.review_to, &Utc));
        assert!(!input.valid(input.review_from, &Utc));
        input.decision = "fund".into();
        assert!(!input.valid(input.review_to, &Utc));
        input.decision_id = "experiments".into();
        input.review_from += chrono::Duration::minutes(1);
        assert!(!input.valid(input.review_to, &Utc));
        Ok(())
    }
}
