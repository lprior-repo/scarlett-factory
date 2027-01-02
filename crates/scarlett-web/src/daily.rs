mod reviews;
mod improvements;
mod bets;
mod routing;
mod distributions;

use dioxus::prelude::*;
use scarlett_core::daily::{
    DailyBoard, DailyGoal, DailyReport, Measure, NaiveDate, SAMPLES, Signal,
};

use crate::{
    api::{self, PROJECTS, encode},
    goals::percent,
    shell::ErrorNotice,
};

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Count,
    Percent,
    Duration,
    Dollars,
}

impl Unit {
    fn show(self, value: f64) -> String {
        let value = if value == 0.0 { 0.0 } else { value };
        match self {
            Self::Count => grouped(value),
            Self::Percent => percent(value),
            Self::Duration => {
                let minutes = (value / 60_000.0).round();
                if minutes < 60.0 {
                    format!("{minutes}m")
                } else {
                    format!("{}h {}m", (minutes / 60.0).floor(), minutes % 60.0)
                }
            }
            Self::Dollars if value > 0.0 && value < 0.0001 => "<$0.0001".to_owned(),
            Self::Dollars if value > 0.0 && value < 0.01 => format!("${value:.4}"),
            Self::Dollars => format!("${value:.2}"),
        }
    }

    fn change(self, value: f64, previous: f64) -> String {
        self.change_since(value, previous, "the day before")
    }

    fn change_since(self, value: f64, previous: f64, since: &str) -> String {
        let change = value - previous;
        let size = |change: f64| match self {
            Self::Percent => format!("{change:.1} points"),
            _ => self.show(change),
        };
        if change == 0.0 {
            return format!("Same as {since}");
        }
        let magnitude = size(change.abs());
        let magnitude = if magnitude == size(0.0) {
            match self {
                Self::Count => "<1",
                Self::Percent => "<0.1 points",
                Self::Duration => "<1m",
                Self::Dollars => "<$0.0001",
            }
        } else {
            &magnitude
        };
        let sign = if change < 0.0 { "−" } else { "+" };
        format!("{sign}{magnitude} since {since}")
    }
}

fn grouped(value: f64) -> String {
    let digits = format!("{value:.0}");
    if digits == "-0" {
        return "0".to_owned();
    }
    let (sign, digits) = digits
        .strip_prefix('-')
        .map_or(("", digits.as_str()), |digits| ("-", digits));
    let mut out = String::with_capacity(sign.len() + digits.len() + digits.len() / 3);
    out.push_str(sign);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn change(value: Option<f64>, previous: Option<f64>, unit: Unit) -> Option<String> {
    let value = value?;
    Some(previous.map_or_else(
        || "No value the day before".to_owned(),
        |previous| unit.change(value, previous),
    ))
}

fn tile_change(measure: Measure, unit: Unit, recorded_total: bool) -> Option<String> {
    if recorded_total && measure.value.is_some() && measure.previous.is_none() {
        Some("No comparable daily change".to_owned())
    } else {
        change(measure.value, measure.previous, unit)
    }
}

fn failure_name(class: Option<&str>) -> String {
    class
        .filter(|value| value.chars().any(|c| c != '_' && !c.is_whitespace()))
        .map_or_else(
            || "cause not recorded".to_owned(),
            |class| class.replace('_', " "),
        )
}

#[component]
pub(super) fn DailyPanel(project_id: String) -> Element {
    let mut date = use_signal(|| None::<NaiveDate>);
    let chosen = date();
    let mut report = use_resource(use_reactive!(|(project_id, chosen)| async move {
        let day = chosen.map_or_else(String::new, |day| format!("?date={day}"));
        let url = format!("{PROJECTS}/{}/daily{day}", encode(&project_id));
        api::get::<DailyReport>(&url).await
    }));
    let state = report.read();
    rsx! {
        section { class: "operations-goals", "data-testid": "factory-daily", aria_labelledby: "daily-title",
            h2 { id: "daily-title", "Daily report" }
            match &*state {
                None => rsx! { p { role: "status", "Loading the daily report…" } },
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: format!("Daily report unavailable: {error}") }
                    button { r#type: "button", onclick: move |_| report.restart(), "Retry daily report" }
                },
                Some(Ok(snapshot)) => {
                    let (earlier, later) = (snapshot.earlier, snapshot.later);
                    rsx! {
                        div { class: "flow-snapshot-controls",
                            button { r#type: "button", disabled: earlier.is_none(),
                                onclick: move |_| date.set(earlier), "Earlier day" }
                            button { r#type: "button", disabled: later.is_none(),
                                onclick: move |_| date.set(later), "Later day" }
                        }
                        Report { report: snapshot.clone(), project_id: project_id.clone(), refresh: move |_| report.restart() }
                    }
                },
            }
        }
    }
}

fn work_mix_share(mix: &scarlett_core::daily::DailyWorkMix, kind: &str) -> String {
    let total: i64 = mix.counts.values().sum();
    if total == 0 {
        return "No delivered work".to_owned();
    }
    let count = mix.counts.get(kind).copied().unwrap_or(0);
    format!("{count} ({:.1}%)", count as f64 * 100.0 / total as f64)
}

fn card_cost_amount(usd: Option<f64>, unpriced_runs: i64) -> String {
    match usd {
        None => "Not recorded".into(),
        Some(usd) if unpriced_runs > 0 => {
            format!("{} recorded ({unpriced_runs} unpriced runs)", Unit::Dollars.show(usd))
        }
        Some(usd) => Unit::Dollars.show(usd),
    }
}

#[component]
fn Report(report: DailyReport, project_id: String, refresh: EventHandler<()>) -> Element {
    let from = crate::dates::decision_time(&report.from.to_rfc3339());
    let to = crate::dates::decision_time(&report.to.to_rfc3339());
    let measures = [&report.published, &report.runs_started];
    let learned = measures.iter().find_map(|measure| match measure.signal {
        Signal::Learning { days } => Some(days),
        _ => None,
    });
    rsx! {
        p { class: "muted", "{from} to {to}" }
        dl { class: "metrics-tiles",
            for goal in report.goals.iter() {
                GoalTile { key: "{goal.id}", goal: goal.clone() }
            }
            Tile { label: "Cards published", measure: report.published, unit: Unit::Count }
            Tile { label: "Runs started", measure: report.runs_started, unit: Unit::Count }
            Tile { label: "Run success", measure: report.run_success_percent, unit: Unit::Percent }
            Tile { label: "Recorded tokens", measure: report.tokens, unit: Unit::Count, recorded_total: true }
            Tile { label: "Recorded cost", measure: report.cost_usd, unit: Unit::Dollars, recorded_total: true }
        }
        p { class: "muted metrics-sample",
            "{report.runs_ended} runs ended; {report.runs_with_tokens} recorded tokens and {report.runs_with_cost} recorded a cost. Daily changes and unusual ranges use fully recorded totals only."
        }
        if !report.planning_budgets.is_empty() {
            h3 { "Current objective budgets" }
            ul {
                for item in &report.planning_budgets {
                    li { key: "{item.objective_id}",
                        "{item.title}: agents {item.budget.agent_micro_usd}, hosting {item.budget.hosting_micro_usd}, inference {item.budget.inference_micro_usd} micro USD"
                    }
                }
            }
        }
        if !report.debt_capacity.is_empty() {
            h3 { "Debt and feature capacity" }
            ul {
                for review in &report.debt_capacity {
                    li { key: "{review.objective_id}",
                        "{review.title}: debt deliveries {review.debt_cycles[0]} and {review.debt_cycles[1]}; feature deliveries before {review.earlier_features}, after {review.later_features}. "
                        match review.capacity_increased {
                            Some(true) => "Feature throughput increased",
                            Some(false) => "Feature throughput did not increase",
                            None => "Insufficient debt delivery across both cycles",
                        }
                    }
                }
            }
        }
        if !report.lane_defect_alerts.is_empty() {
            h3 { "Feature and defect alerts" }
            ul {
                for alert in &report.lane_defect_alerts {
                    li { key: "{alert.lane}",
                        "{alert.lane}: {alert.recent_features} feature deliveries, up from {alert.previous_features}; {alert.defects} defects followed within 72 hours"
                    }
                }
            }
        }
        if !report.work_mixes.is_empty() {
            h3 { "Work mix by objective" }
            for mix in &report.work_mixes {
                section { key: "{mix.objective_id}",
                    h4 { "{mix.title}" }
                    p { "{mix.from} to {mix.to}" }
                    table {
                        thead { tr { th { "Work type" } th { "Target" } th { "Delivered" } } }
                        tbody {
                            for (kind, target) in [("feature", mix.targets.feature_percent), ("defect", mix.targets.defect_percent), ("risk", mix.targets.risk_percent), ("debt", mix.targets.debt_percent)] {
                                tr {
                                    td { "{kind}" }
                                    td { "{target}%" }
                                    td { "{work_mix_share(mix, kind)}" }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !report.card_costs.is_empty() {
            details {
                summary { "Cost by card (up to 100 cards with runs ending that day)" }
                ul {
                    for cost in &report.card_costs {
                        li { key: "{cost.work_item_id}",
                            "{cost.work_item_id} · That day: {card_cost_amount(cost.recorded_usd, cost.unpriced_runs)}"
                            " · Through that day: {card_cost_amount(cost.lifetime_usd, cost.lifetime_unpriced_runs)}"
                        }
                    }
                }
            }
        }
        if !report.failures.is_empty() {
            h3 { "Failed runs" }
            ul {
                for failure in report.failures.iter() {
                    li { "{failure.runs} · {failure_name(failure.class.as_deref())}" }
                }
            }
        }
        if !report.station_failures.is_empty() {
            h3 { "Failures by station" }
            ol {
                for failure in &report.station_failures {
                    li { "{failure.station} · {failure_name(Some(&failure.class))} · {failure.runs}" }
                }
            }
        }
        if !report.weekly_routing.is_empty() || !report.routing_proposals.is_empty() {
            {routing::review(&report.weekly_routing, &report.routing_proposals)}
        }
        if !report.weekly_bet_scorecards.is_empty() {
            h3 { "Weekly bet scorecard" }
            for scorecard in &report.weekly_bet_scorecards {
                bets::Scorecard { key: "{scorecard.objective_id}", scorecard: scorecard.clone(), project_id: project_id.clone(), refresh, editable: report.later.is_none() }
            }
        }
        if !report.weekly_improvements.is_empty() {
            h3 { "Weekly improvement experiments" }
            for item in &report.weekly_improvements {
                improvements::Improvement { key: "{item.objective_id}", review: item.clone(), project_id: project_id.clone(), refresh, editable: report.later.is_none() }
            }
        }
        if !report.weekly_feedback.is_empty() {
            {reviews::weekly_feedback(&report.weekly_feedback)}
        }
        if !report.weeks.is_empty() {
            h3 { "Weekly review" }
            p { class: "muted", "Weeks start Monday at 08:00 server time. Waiting excludes recorded run time." }
            if let Some(constraint) = &report.weekly_constraint {
                {reviews::constraint(constraint)}
            }
            for week in &report.weeks {
                article { class: "flow-board",
                    h4 {
                        "{crate::dates::decision_time(&week.from.to_rfc3339())} to {crate::dates::decision_time(&week.to.to_rfc3339())}"
                        if week.partial { " · Partial week" }
                    }
                    if let Some(top) = week.waits.first() {
                        p { strong { "Longest wait: {top.board} / {top.phase}" } " · {Unit::Duration.show(top.wait_ms as f64)}" }
                        details {
                            summary { "Waiting by station" }
                            ul {
                                for wait in &week.waits {
                                    li { "{wait.board} / {wait.phase} · {Unit::Duration.show(wait.wait_ms as f64)}" }
                                }
                            }
                        }
                    } else {
                        p { "No measured waiting time." }
                    }
                    if week.excluded_cards > 0 {
                        p { class: "muted", "Waiting after a missing run end was excluded for {week.excluded_cards} cards." }
                    }
                    if week.failures.is_empty() {
                        p { "No recorded failures." }
                    } else {
                        h4 { "Failed runs by cause" }
                        ol {
                            for failure in &week.failures {
                                li {
                                    "{failure_name(failure.class.as_deref())} · {failure.runs}"
                                    if !failure.example_run_ids.is_empty() {
                                        ul {
                                            aria_label: "Example run IDs",
                                            for run_id in &failure.example_run_ids {
                                                li { code { "{run_id}" } }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !report.monthly_distributions.is_empty() {
            {distributions::monthly(&report.monthly_distributions)}
        }
        if let Some(monthly) = &report.monthly_goals {
            {reviews::monthly_goals(monthly)}
        }
        if report.review_replay.cards > 0 {
            h3 { "Replay: skip the first review?" }
            p { "Through this report, {report.review_replay.cards} published cards had a completed review. Review sent {report.review_replay.returned} back to Building." }
            if let Some(cost) = report.review_replay.cost_usd {
                p { "Recorded first-review cost: {Unit::Dollars.show(cost)} across {report.review_replay.priced} priced cards." }
            }
            if report.review_replay.keep_review() {
                strong { "Keep review: skipping it would miss a return to Building." }
            } else {
                p { "No decision. Removing review requires independent holdout evidence." }
            }
            p { class: "muted", "Historical comparison only. Minimum {scarlett_core::daily::ReviewReplay::MIN_CARDS} cards, zero missed returns. No policy changes." }
        }
        for board in report.boards.iter() {
            BoardFlow { key: "{board.board}", board: board.clone() }
        }
        if let Some(days) = learned {
            p { class: "muted metrics-sample",
                "Unusual values are flagged once a number has {SAMPLES} earlier days. This project has {days}."
            }
        }
        p { class: "muted metrics-sample",
            "Not measured yet: main branch health, budgets, first-pass yield, escalations, bets, planned against actual work."
        }
    }
}

#[component]
fn BoardFlow(board: DailyBoard) -> Element {
    let load: Vec<String> = board
        .load
        .iter()
        .map(|station| format!("{} {}", station.phase, station.cards))
        .collect();
    let mix: Vec<String> = board
        .completed_by_kind
        .iter()
        .map(|(kind, cards)| format!("{kind} {cards}"))
        .collect();
    rsx! {
        article { class: "flow-board", aria_label: "{board.board} board",
            h3 { "{board.board} board" }
            dl { class: "metrics-tiles",
                Tile { label: "Completed", measure: board.completed, unit: Unit::Count }
                Tile { label: "Median flow time", measure: board.flow_time_p50_ms, unit: Unit::Duration }
                Tile { label: "Time in runs", measure: board.efficiency_percent, unit: Unit::Percent }
            }
            if !mix.is_empty() {
                p { class: "muted", "Completed by type: {mix.join(\", \")}" }
            }
            if !load.is_empty() {
                p { class: "muted", "Cards at the end of the day: {load.join(\", \")}" }
            }
            if let Some(phase) = &board.biggest_wait {
                p { class: "muted", "Most time spent in: {phase}" }
            }
        }
    }
}

#[component]
fn GoalTile(goal: DailyGoal) -> Element {
    let change = change(goal.current_percent, goal.previous_percent, Unit::Percent);
    rsx! {
        div {
            dt { "{goal.title}" }
            dd { class: if goal.current_percent.is_none() { "unmeasured" },
                {goal.current_percent.map_or_else(|| "Not measured".to_owned(), percent)}
            }
            dd { class: "tile-note", "Target {percent(goal.target_percent)}" }
            if let Some(change) = change {
                dd { class: "tile-note", "{change}" }
            }
        }
    }
}

#[component]
fn Tile(
    label: &'static str,
    measure: Measure,
    unit: Unit,
    #[props(default)] recorded_total: bool,
) -> Element {
    rsx! {
        div {
            dt { "{label}" }
            dd { class: if measure.value.is_none() { "unmeasured" },
                {measure.value.map_or_else(|| "Not measured".to_owned(), |value| unit.show(value))}
            }
            if let Some(change) = tile_change(measure, unit, recorded_total) {
                dd { class: "tile-note", "{change}" }
            }
            if let Signal::Unusual { low, high } = measure.signal {
                dd { class: "tile-note", strong { "Unusual" } ", normally {unit.show(low)} to {unit.show(high)}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlabeled_failure_rows_have_a_visible_cause() -> Result<(), serde_json::Error> {
        for class in [
            None,
            Some(""),
            Some("   "),
            Some("\t\n"),
            Some("_"),
            Some("__ _"),
            Some("\u{2003}_"),
        ] {
            let row: scarlett_core::daily::Failure =
                serde_json::from_value(serde_json::json!({"class": class, "runs": 3}))?;
            assert_eq!(row.runs, 3);
            assert_eq!(
                failure_name(row.class.as_deref()),
                "cause not recorded",
                "{class:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn recorded_failure_labels_keep_existing_formatting() {
        for (class, displayed) in [
            ("timeout_error", "timeout error"),
            ("x", "x"),
            ("_a__", " a  "),
            ("é_2", "é 2"),
        ] {
            assert_eq!(failure_name(Some(class)), displayed);
        }
    }

    #[test]
    fn values_and_changes_read_in_their_own_unit() {
        assert_eq!(Unit::Count.show(1_234_567.0), "1,234,567");
        assert_eq!(Unit::Count.show(999.0), "999");
        assert_eq!(Unit::Duration.show(5_400_000.0), "1h 30m");
        assert_eq!(
            Unit::Duration.change(0.0, 3_600_000.0),
            "−1h 0m since the day before"
        );
        assert_eq!(
            Unit::Dollars.change(2.5, 1.0),
            "+$1.50 since the day before"
        );
        assert_eq!(Unit::Dollars.change(1.0, 1.0), "Same as the day before");
        assert_eq!(Unit::Dollars.show(0.000829), "$0.0008");
        assert_eq!(
            Unit::Percent.change(100.0, 100.0 / 9.0),
            "+88.9 points since the day before"
        );
        assert_eq!(change(None, Some(1.0), Unit::Count), None);
    }

    #[test]
    fn distinguishes_positive_sub_precision_costs_from_zero() {
        assert_eq!(Unit::Dollars.show(0.0), "$0.00");
        assert_eq!(Unit::Dollars.show(0.000001), "<$0.0001");
        assert_eq!(Unit::Dollars.show(0.000099), "<$0.0001");
        assert_eq!(Unit::Dollars.show(0.0001), "$0.0001");
        assert_eq!(Unit::Dollars.show(0.000829), "$0.0008");
        assert_eq!(Unit::Dollars.show(0.01), "$0.01");
    }
    #[test]
    fn preserves_small_positive_and_negative_cost_changes() {
        assert_eq!(
            Unit::Dollars.change(0.000001, 0.0),
            "+<$0.0001 since the day before"
        );
        assert_eq!(
            Unit::Dollars.change(0.0, 0.000001),
            "−<$0.0001 since the day before"
        );
        assert_eq!(Unit::Dollars.change(0.0, 0.0), "Same as the day before");
        assert_eq!(
            Unit::Dollars.change(2.5, 1.0),
            "+$1.50 since the day before"
        );
    }

    #[test]
    fn small_nonzero_percent_changes_are_not_unchanged() {
        let previous = 7_999.0 / 10_000.0 * 100.0;
        let current = 800.0 / 1_000.0 * 100.0;
        assert_eq!(Unit::Percent.show(previous), "79.9%");
        assert_eq!(Unit::Percent.show(current), "80%");
        assert_eq!(
            Unit::Percent.change(current, previous),
            "+<0.1 points since the day before"
        );
        assert_eq!(
            Unit::Percent.change(previous, current),
            "−<0.1 points since the day before"
        );
        assert_eq!(
            Unit::Percent.change(current, current),
            "Same as the day before"
        );
    }

    #[test]
    fn small_nonzero_duration_changes_are_not_unchanged() {
        assert_eq!(Unit::Duration.show(29_999.0), "0m");
        assert_eq!(Unit::Duration.show(30_001.0), "1m");
        assert_eq!(
            Unit::Duration.change(30_001.0, 29_999.0),
            "+<1m since the day before"
        );
        assert_eq!(
            Unit::Duration.change(29_999.0, 30_001.0),
            "−<1m since the day before"
        );
        assert_eq!(
            Unit::Duration.change(30_001.0, 30_001.0),
            "Same as the day before"
        );
        assert_eq!(
            change(Some(30_001.0), None, Unit::Duration),
            Some("No value the day before".to_owned())
        );
    }

    #[test]
    fn count_changes_do_not_report_nonzero_as_equal() {
        assert_eq!(Unit::Count.change(1.25, 1.0), "+<1 since the day before");
        assert_eq!(Unit::Count.change(1.0, 1.25), "−<1 since the day before");
        assert_eq!(Unit::Count.change(2.0, 1.0), "+1 since the day before");
        assert_eq!(Unit::Count.change(1.0, 1.0), "Same as the day before");
    }

    #[test]
    fn recorded_tile_describes_missing_comparison_without_implying_missing_value() {
        let measure = Measure {
            value: Some(4.0),
            previous: None,
            signal: Signal::NoValue,
        };
        assert_eq!(
            tile_change(measure, Unit::Dollars, true),
            Some("No comparable daily change".to_owned())
        );
        assert_eq!(
            tile_change(measure, Unit::Dollars, false),
            Some("No value the day before".to_owned())
        );
        let complete = Measure {
            previous: Some(8.0),
            ..measure
        };
        assert_eq!(
            tile_change(complete, Unit::Dollars, true),
            Some("−$4.00 since the day before".to_owned())
        );
        assert_eq!(
            tile_change(
                Measure {
                    value: None,
                    ..measure
                },
                Unit::Dollars,
                true
            ),
            None
        );
    }

    #[test]
    fn negative_count_grouping_and_signed_zero_are_displayed_consistently() {
        assert_eq!(grouped(-100.0), "-100");
        assert_eq!(grouped(-100_000.0), "-100,000");
        assert_eq!(grouped(-0.25), "0");
        assert_eq!(Unit::Count.show(-0.0), "0");
        assert_eq!(Unit::Percent.show(-0.0), "0%");
        assert_eq!(Unit::Duration.show(-0.0), "0m");
        assert_eq!(Unit::Dollars.show(-0.0), "$0.00");
    }
}
