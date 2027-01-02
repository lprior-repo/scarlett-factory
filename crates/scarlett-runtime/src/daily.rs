use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use scarlett_core::daily::{
    DailyBoard, DailyGoal, DailyReport, Failure, Measure, Station, before, due, latest,
};
use scarlett_core::flow::{BoardFlow, FlowReport, PhaseKind, PreparedFlow, Window};
use sqlx::PgPool;

use crate::flow::store::{StoreError, load};
use crate::goals::{self, GoalReadError};

mod bets;
mod budget;
mod budget_signals;
mod cadence;
mod capacity;
mod debt_capacity;
mod decisions;
mod delivery;
mod flow_quality;
mod goal_flow;
mod lane_alerts;
mod main_health;
mod measured_bets;
pub mod improvement_work;
mod mixes;
pub mod monthly_learning;
mod near_misses;
mod quality;
mod outcome_cost;
mod plan;
mod routing;
mod reviews;
mod station_failures;

/// Days read before the reported one, so quiet days do not starve the limits.
const HISTORY_DAYS: u64 = 60;

#[derive(Debug, thiserror::Error)]
pub enum DailyError {
    #[error("the report for {0} is not due yet")]
    NotDue(NaiveDate),
    #[error(transparent)]
    Goals(#[from] GoalReadError),
    #[error("the day's flow could not be read")]
    Flow(#[from] StoreError),
    #[error("the day's events could not be read")]
    Events(#[from] sqlx::Error),
    #[error("the current budget could not be read")]
    Budget(#[from] crate::pg::cost_control::CostError),
}

const FIRST_EVENT_SQL: &str =
    "SELECT min(at) FROM scarlett.event WHERE org_id = $1 AND factory_project_id = $2";

const PUBLISHED_SQL: &str = "SELECT min(at) FROM scarlett.event \
WHERE kind = 'publish' AND org_id = $1 AND factory_project_id = $2 \
GROUP BY work_item_id HAVING min(at) >= $3 AND min(at) < $4";

const ENDED_SQL: &str = "SELECT at, run_id, outcome, failure_class, tokens, cost_usd::float8 AS cost_usd \
FROM scarlett.event \
WHERE kind = 'run_end' AND org_id = $1 AND factory_project_id = $2 AND at >= $3 AND at < $4 \
ORDER BY at, id";

const FAILURE_EXAMPLES: usize = 3;

#[derive(Default)]
struct FailureTally {
    runs: u32,
    example_run_ids: Vec<String>,
}

impl FailureTally {
    fn example(&mut self, run_id: &str) {
        if self.example_run_ids.len() < FAILURE_EXAMPLES
            && !self.example_run_ids.iter().any(|id| id == run_id)
        {
            self.example_run_ids.push(run_id.to_owned());
        }
    }
}

#[derive(sqlx::FromRow)]
struct Ended {
    at: DateTime<Utc>,
    run_id: String,
    outcome: String,
    failure_class: Option<String>,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
}

#[derive(Default)]
struct Day {
    published: u32,
    ended: u32,
    complete: u32,
    tokens: Option<f64>,
    with_tokens: u32,
    cost_usd: Option<f64>,
    with_cost: u32,
    failures: BTreeMap<Option<String>, FailureTally>,
}

impl Day {
    fn add(&mut self, run: Ended) {
        self.ended += 1;
        self.complete += u32::from(run.outcome == "complete");
        if let Some(tokens) = run.tokens {
            *self.tokens.get_or_insert(0.0) += tokens as f64;
            self.with_tokens += 1;
        }
        if let Some(cost) = run.cost_usd {
            *self.cost_usd.get_or_insert(0.0) += cost;
            self.with_cost += 1;
        }
        if run.outcome == "error" {
            let tally = self.failures.entry(run.failure_class).or_default();
            tally.runs += 1;
            tally.example(&run.run_id);
        }
    }

    fn success_percent(&self) -> Option<f64> {
        (self.ended > 0).then(|| f64::from(self.complete) * 100.0 / f64::from(self.ended))
    }
}

/// Measures the observed totals independently: recording costs does not imply recording tokens.
fn recorded_usage_measures(days: &[Day]) -> (Measure, Measure) {
    let tokens = Measure::of_recorded(
        days.iter()
            .map(|day| (day.tokens, day.with_tokens == day.ended)),
    );
    let cost = Measure::of_recorded(
        days.iter()
            .map(|day| (day.cost_usd, day.with_cost == day.ended)),
    );
    (tokens, cost)
}

/// Builds the report from the event log on every call: a closed day does not
/// change, so there is no stored copy that could disagree with the log.
pub async fn report<Z: TimeZone>(
    pool: &PgPool,
    goals_file: Option<&Path>,
    org_id: &str,
    project_id: &str,
    date: Option<NaiveDate>,
    (now, zone): (DateTime<Utc>, &Z),
) -> Result<DailyReport, DailyError> {
    let newest = latest(now, zone);
    let date = date.unwrap_or(newest);
    if date > newest {
        return Err(DailyError::NotDue(date));
    }
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(FIRST_EVENT_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(pool)
        .await?;
    let from = due(before(date, 1), zone);
    let to = due(date, zone);

    // Days before the first event are not quiet days; the log did not exist yet.
    let mut starts: Vec<DateTime<Utc>> = (2..=HISTORY_DAYS + 1)
        .map(|back| due(before(date, back), zone))
        .take_while(|_| first.is_some())
        .collect();
    starts.reverse();
    starts.extend([from, to]);
    let windows: Vec<(DateTime<Utc>, DateTime<Utc>)> = starts
        .iter()
        .copied()
        .zip(starts.iter().copied().skip(1))
        .filter(|(start, end)| *start == from || first.is_some_and(|first| first < *end))
        .collect();
    let oldest = windows.first().map_or(from, |(start, _)| *start);
    let day_of = |at: DateTime<Utc>| windows.partition_point(|(_, end)| *end <= at);

    let mut days: Vec<Day> = windows.iter().map(|_| Day::default()).collect();
    let published: Vec<DateTime<Utc>> = sqlx::query_scalar(PUBLISHED_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(oldest)
        .bind(to)
        .fetch_all(pool)
        .await?;
    for at in published {
        if let Some(day) = days.get_mut(day_of(at)) {
            day.published += 1;
        }
    }
    let ended: Vec<Ended> = sqlx::query_as(ENDED_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(oldest)
        .bind(to)
        .fetch_all(pool)
        .await?;
    for run in ended {
        if let Some(day) = days.get_mut(day_of(run.at)) {
            day.add(run);
        }
    }

    let loaded = load(pool, org_id, project_id).await?;
    let prepared = PreparedFlow::new(&loaded.boards, &loaded.cards, &loaded.runs);
    let flows: Vec<FlowReport> = windows
        .iter()
        .map(|(start, end)| {
            let window = Window {
                since_ms: start.timestamp_millis(),
                until_ms: end.timestamp_millis() - 1,
            };
            prepared.compute(window)
        })
        .collect();

    let measure =
        |value: fn(&Day) -> Option<f64>| Measure::of(&days.iter().map(value).collect::<Vec<_>>());
    let started: Vec<_> = flows
        .iter()
        .map(|flow| Some(f64::from(flow.runs.started)))
        .collect();
    let last = days.last();
    let (recorded_tokens, recorded_cost) = recorded_usage_measures(&days);
    let (cards, priced, cost_usd, returned) = sqlx::query_as(include_str!("review_replay.sql"))
        .bind(org_id)
        .bind(project_id)
        .bind(to)
        .fetch_one(pool)
        .await?;
    let card_costs = card_costs(pool, org_id, project_id, from, to).await?;
    let station_failures = station_failures::rank(pool, org_id, project_id, from, to).await?;
    let weeks = weeks(&loaded, &days, &windows, date, zone, first);
    let weekly_constraint = scarlett_core::daily::reviews::constraint(&weeks);
    let (weekly_routing, routing_proposals) = routing::review(pool, org_id, project_id, date, zone).await?;
    let goals_file = match goals_file {
        Some(path) => Some(goals::load(path).await?),
        None => None,
    };
    let monthly_goals =
        reviews::monthly_goals(pool, goals_file.as_ref(), org_id, project_id, date, zone).await?;
    let weekly_feedback = if goals_file.is_some() {
        reviews::weekly_feedback(pool, org_id, project_id, date, zone).await?
    } else {
        Vec::new()
    };
    let mut report = DailyReport {
        date,
        from,
        to,
        earlier: first
            .is_some_and(|first| first < from)
            .then(|| before(date, 1)),
        later: date.succ_opt().filter(|next| *next <= newest),
        goals: daily_goals(pool, goals_file.as_ref(), org_id, project_id, (due(before(date, 2), zone), from, to)).await?,
        planning_budgets: goals_file.as_ref().map_or_else(Vec::new, |file| {
            file.for_project(project_id).filter_map(|objective| {
                objective.planning_inputs.as_ref().map(|inputs| scarlett_core::daily::DailyPlanningBudget {
                    objective_id: objective.id.clone(),
                    title: objective.title.clone(),
                    budget: inputs.budget.clone(),
                })
            }).collect()
        }),
        work_mixes: mixes::report(pool, goals_file.as_ref(), org_id, project_id, to).await?,
        lane_defect_alerts: lane_alerts::report(pool, org_id, project_id, to).await?,
        plan_vs_actual: Some(plan::report(pool, org_id, project_id, due(before(date, 2), zone), from, to).await?),
        weekly_near_misses: near_misses::report(pool, org_id, project_id, to).await?,
        debt_capacity: debt_capacity::report(pool, goals_file.as_ref(), org_id, project_id, to).await?,
        published: measure(|day| Some(f64::from(day.published))),
        runs_started: Measure::of(&started),
        run_success_percent: measure(Day::success_percent),
        runs_ended: last.map_or(0, |day| day.ended),
        tokens: recorded_tokens,
        runs_with_tokens: last.map_or(0, |day| day.with_tokens),
        cost_usd: recorded_cost,
        runs_with_cost: last.map_or(0, |day| day.with_cost),
        card_costs,
        failures: last.map_or_else(Vec::new, |day| {
            let failures = day.failures.iter();
            failures
                .map(|(class, tally)| Failure {
                    class: class.clone(),
                    runs: tally.runs,
                    example_run_ids: tally.example_run_ids.clone(),
                })
                .collect()
        }),
        station_failures,
        quality: quality::report(pool, org_id, project_id, from, to).await?,
        decisions: decisions::report(pool, goals_file.as_ref(), org_id, project_id, to).await?,
        main_health: main_health::report(pool, org_id, project_id, to).await?,
        budget_signals: if date == newest { budget_signals::report(pool, org_id, project_id, to, now).await? } else { Vec::new() },
        boards: daily_boards(&flows),
        merge_flow: delivery::report(pool, org_id, project_id, from, to, goals_file.as_ref(),
            scarlett_core::flow::weekly::waits(&loaded.boards, &loaded.cards, &loaded.runs,
                from.timestamp_millis(), to.timestamp_millis()).0).await?,
        flow_quality: flow_quality::report(pool, org_id, project_id, (due(before(date, 2), zone), from, to)).await?,
        weeks,
        weekly_constraint,
        weekly_feedback,
        weekly_goal_comparison: period_goals(pool, goals_file.as_ref(), org_id, project_id, date, zone, ReviewPeriod::Week).await?,
        quarterly_goal_comparison: period_goals(pool, goals_file.as_ref(), org_id, project_id, date, zone, ReviewPeriod::Quarter).await?,
        weekly_improvements: reviews::weekly_improvements(pool, goals_file.as_ref(), org_id, project_id, to, if date == newest { now } else { to }).await?,
        weekly_bet_scorecards: bets::scorecards(pool, goals_file.as_ref(), org_id, project_id, date, zone).await?,
        bets: measured_bets::report(pool, org_id, project_id, from, to).await?,
        weekly_routing,
        routing_proposals,
        monthly_goals,
        monthly_distributions: mixes::monthly(pool, goals_file.as_ref(), org_id, project_id, date, zone).await?,
        monthly_capacity: capacity::report(pool, org_id, project_id, date).await?,
        monthly_budgets: budget::report(pool, org_id, project_id, date, to).await?,
        monthly_outcome_costs: outcome_cost::report(pool, org_id, project_id, date, zone, to).await?,
        review_replay: scarlett_core::daily::ReviewReplay {
            cards,
            priced,
            cost_usd,
            returned,
        },
        cadence_reviews: Vec::new(),
        anti_patterns: Vec::new(),
    };
    report.anti_patterns = scarlett_core::daily::anti_patterns::evaluate(&report);
    report.cadence_reviews = cadence::reviews(
        pool, org_id, project_id, date, if date == newest { now } else { to }, zone, first, &report,
    ).await?;
    Ok(report)
}

async fn card_costs(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<scarlett_core::daily::CardCost>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, Option<f64>, i64, Option<f64>, i64)>(include_str!(
        "daily/card_costs.sql"
    ))
    .bind(org_id)
    .bind(project_id)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(work_item_id, recorded_usd, unpriced_runs, lifetime_usd, lifetime_unpriced_runs)| {
            scarlett_core::daily::CardCost {
                work_item_id,
                recorded_usd,
                unpriced_runs,
                lifetime_usd,
                lifetime_unpriced_runs,
            }
        })
        .collect())
}

fn weeks<Z: TimeZone>(
    loaded: &crate::flow::store::Loaded,
    days: &[Day],
    windows: &[(DateTime<Utc>, DateTime<Utc>)],
    date: NaiveDate,
    zone: &Z,
    first: Option<DateTime<Utc>>,
) -> Vec<scarlett_core::daily::Week> {
    let offset = u64::from(date.weekday().num_days_from_monday());
    let monday = before(date, offset);
    let mut end = date;
    let mut reports = Vec::new();
    for n in 0..=4 {
        let start = before(monday, n * 7);
        if start == end {
            continue;
        }
        let (from, to) = (due(start, zone), due(end, zone));
        if first.is_none_or(|at| at >= to)
            && !loaded.cards.iter().any(|card| {
                card.history
                    .iter()
                    .any(|stay| stay.entered_ms < to.timestamp_millis())
            })
        {
            break;
        }
        let failures = weekly_failures(days.iter().zip(windows).filter_map(|(day, &(at, _))| {
            (at >= from && at < to).then_some(day)
        }));
        let (waits, excluded_cards) = scarlett_core::flow::weekly::waits(
            &loaded.boards,
            &loaded.cards,
            &loaded.runs,
            from.timestamp_millis(),
            to.timestamp_millis(),
        );
        reports.push(scarlett_core::daily::Week {
            from,
            to,
            partial: n == 0,
            waits,
            excluded_cards,
            failures,
        });
        end = start;
    }
    reports
}

fn weekly_failures<'a>(days: impl Iterator<Item = &'a Day>) -> Vec<Failure> {
    let mut counts = BTreeMap::<_, FailureTally>::new();
    for day in days {
        for (class, daily) in &day.failures {
            let total = counts.entry(class).or_default();
            total.runs += daily.runs;
            for run_id in &daily.example_run_ids {
                total.example(run_id);
            }
        }
    }
    let mut failures: Vec<_> = counts
        .into_iter()
        .map(|(class, tally)| Failure {
            class: (*class).clone(),
            runs: tally.runs,
            example_run_ids: tally.example_run_ids,
        })
        .collect();
    failures.sort_by_key(|f| (std::cmp::Reverse(f.runs), f.class.is_none()));
    failures
}

#[derive(Clone, Copy)]
enum ReviewPeriod { Week, Quarter }

async fn period_goals<Z: TimeZone>(pool: &PgPool, file: Option<&scarlett_core::goals::GoalsFile>, org: &str, project: &str, date: NaiveDate, zone: &Z, period: ReviewPeriod) -> Result<Vec<DailyGoal>, GoalReadError> {
    if !file.is_some_and(|file| file.for_project(project).next().is_some()) { return Ok(Vec::new()) }
    let dates = match period {
        ReviewPeriod::Week => {
            let end = before(date, u64::from(date.weekday().num_days_from_monday()));
            Some((before(end, 14), before(end, 7), end))
        }
        ReviewPeriod::Quarter => {
            let end = NaiveDate::from_ymd_opt(date.year(), (date.month0() / 3) * 3 + 1, 1);
            end.zip(end.and_then(|date| date.checked_sub_months(chrono::Months::new(3))))
                .and_then(|(end, start)| Some((start.checked_sub_months(chrono::Months::new(3))?, start, end)))
        }
    };
    let Some((prior, start, end)) = dates else { return Ok(Vec::new()) };
    daily_goals(pool, file, org, project, (due(prior, zone), due(start, zone), due(end, zone))).await
}

async fn daily_goals(
    pool: &PgPool,
    file: Option<&scarlett_core::goals::GoalsFile>,
    org_id: &str,
    project_id: &str,
    (prior, from, to): (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>),
) -> Result<Vec<DailyGoal>, GoalReadError> {
    let Some(file) = file else {
        return Ok(Vec::new());
    };
    let now = goals::measure(pool, file, org_id, project_id, Some(to)).await?;
    let then = goals::measure(pool, file, org_id, project_id, Some(from)).await?;
    let ids: Vec<_> = now.goals.iter().filter(|goal| goal.since < to).map(|goal| goal.id.as_str()).collect();
    let mut by_goal = goal_flow::report(pool, org_id, project_id, prior, from, to, &ids).await?;
    Ok(now.goals.into_iter().filter_map(|goal| {
        if goal.since >= to { return None; }
        let previous = then.goals.iter().find(|old| old.id == goal.id && old.since == goal.since && old.since < from);
        let key_results = goal.key_results.into_iter().map(|result| {
            let last = previous.and_then(|old| old.key_results.iter().find(|item| item.id == result.id));
            scarlett_core::daily::DailyKeyResult {
                id: result.id, project_wide: result.project_wide, target_percent: result.target_percent,
                current_percent: result.current_percent, previous_percent: last.and_then(|old| old.current_percent),
                assessment: result.assessment, previous_assessment: last.and_then(|old| old.assessment.clone()),
            }
        }).collect();
        let flow = by_goal.remove(&goal.id)?;
        Some(DailyGoal { id: goal.id, title: goal.title, key_results, flow })
    }).collect())
}

/// Every flow report lists the same boards in the same order.
fn daily_boards(flows: &[FlowReport]) -> Vec<DailyBoard> {
    let Some(today) = flows.last() else {
        return Vec::new();
    };
    let in_use = |board: &BoardFlow| {
        board.completed > 0
            || board
                .phases
                .iter()
                .any(|p| p.dwell_ms > 0 || (p.kind != PhaseKind::Terminal && p.load > 0))
    };
    let boards = today.boards.iter().enumerate();
    boards
        .filter(|(_, board)| in_use(board))
        .map(|(index, board)| {
            let measure = |value: fn(&BoardFlow) -> Option<f64>| {
                let days = flows
                    .iter()
                    .map(|flow| flow.boards.get(index).and_then(value));
                Measure::of(&days.collect::<Vec<_>>())
            };
            let waiting = board
                .phases
                .iter()
                .filter(|phase| phase.kind != PhaseKind::Terminal && phase.load > 0);
            DailyBoard {
                board: board.board.clone(),
                completed: measure(|board| Some(f64::from(board.completed))),
                completed_by_kind: board.completed_by_kind.clone(),
                flow_time_p50_ms: measure(|board| board.flow_time_p50_ms.map(|ms| ms as f64)),
                flow_time_consistently_fast: flows.len() >= 4 && flows.iter().rev().take(4).all(|flow| {
                    flow.boards.get(index).and_then(|board| board.flow_time_p50_ms).is_some_and(|ms| ms <= 86_400_000)
                }),
                efficiency_percent: measure(|board| board.efficiency.map(|part| part * 100.0)),
                load: waiting
                    .map(|phase| Station {
                        phase: phase.key.clone(),
                        cards: phase.load,
                    })
                    .collect(),
                biggest_wait: board.constraint.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod daily_recorded_usage_tests {
    use super::*;
    use scarlett_core::daily::Signal;

    fn day(rows: &[(Option<i64>, Option<f64>)]) -> Day {
        let mut day = Day::default();
        for &(tokens, cost_usd) in rows {
            day.add(Ended {
                at: DateTime::<Utc>::default(),
                run_id: String::new(),
                outcome: "complete".to_owned(),
                failure_class: None,
                tokens,
                cost_usd,
            });
        }
        day
    }

    const FULL: [(Option<i64>, Option<f64>); 2] = [(Some(40), Some(3.0)), (Some(40), Some(5.0))];
    const PARTIAL_COST: [(Option<i64>, Option<f64>); 2] = [(Some(20), Some(4.0)), (Some(20), None)];
    const PARTIAL_TOKENS: [(Option<i64>, Option<f64>); 2] =
        [(Some(20), Some(2.0)), (None, Some(2.0))];

    #[test]
    fn weekly_failure_examples_are_distinct_and_bounded_without_capping_counts() {
        let mut earlier = Day::default();
        let mut later = Day::default();
        for (day, ids) in [(&mut earlier, ["a", "b", "c"]), (&mut later, ["a", "d", "e"])] {
            for id in ids {
                day.add(Ended {
                    at: DateTime::<Utc>::default(),
                    run_id: id.to_owned(),
                    outcome: "error".to_owned(),
                    failure_class: Some("env_failure".to_owned()),
                    tokens: None,
                    cost_usd: None,
                });
            }
        }
        let failures = weekly_failures([&earlier, &later].into_iter());
        assert_eq!(failures[0].runs, 6);
        assert_eq!(failures[0].example_run_ids, ["a", "b", "c"]);
    }

    #[test]
    fn current_partial_usage_does_not_hide_the_other_metrics_comparison() {
        let (tokens, cost) = recorded_usage_measures(&[day(&FULL), day(&PARTIAL_COST)]);
        assert_eq!((tokens.value, tokens.previous), (Some(40.0), Some(80.0)));
        assert_eq!((cost.value, cost.previous), (Some(4.0), None));
        assert_eq!(cost.signal, Signal::NoValue);

        let (tokens, cost) = recorded_usage_measures(&[day(&FULL), day(&PARTIAL_TOKENS)]);
        assert_eq!((tokens.value, tokens.previous), (Some(20.0), None));
        assert_eq!(tokens.signal, Signal::NoValue);
        assert_eq!((cost.value, cost.previous), (Some(4.0), Some(8.0)));
    }

    #[test]
    fn previous_partial_usage_does_not_hide_the_other_metrics_comparison() {
        let (tokens, cost) = recorded_usage_measures(&[day(&PARTIAL_COST), day(&FULL)]);
        assert_eq!((tokens.value, tokens.previous), (Some(80.0), Some(40.0)));
        assert_eq!((cost.value, cost.previous), (Some(8.0), None));

        let (tokens, cost) = recorded_usage_measures(&[day(&PARTIAL_TOKENS), day(&FULL)]);
        assert_eq!((tokens.value, tokens.previous), (Some(80.0), None));
        assert_eq!((cost.value, cost.previous), (Some(8.0), Some(4.0)));
    }

    #[test]
    fn fully_recorded_zero_and_missing_usage_remain_distinct() {
        let zero_rows = [(Some(0), Some(0.0)), (Some(0), Some(0.0))];
        let absent_rows = [(None, None), (None, None)];

        let (tokens, cost) = recorded_usage_measures(&[day(&FULL), day(&zero_rows)]);
        assert_eq!((tokens.value, tokens.previous), (Some(0.0), Some(80.0)));
        assert_eq!((cost.value, cost.previous), (Some(0.0), Some(8.0)));
        let (tokens, cost) = recorded_usage_measures(&[day(&zero_rows), day(&FULL)]);
        assert_eq!((tokens.value, tokens.previous), (Some(80.0), Some(0.0)));
        assert_eq!((cost.value, cost.previous), (Some(8.0), Some(0.0)));

        let (tokens, cost) = recorded_usage_measures(&[day(&FULL), day(&absent_rows)]);
        assert_eq!((tokens.value, tokens.previous), (None, None));
        assert_eq!((cost.value, cost.previous), (None, None));
        let (tokens, cost) = recorded_usage_measures(&[day(&absent_rows), day(&FULL)]);
        assert_eq!((tokens.value, tokens.previous), (Some(80.0), None));
        assert_eq!((cost.value, cost.previous), (Some(8.0), None));
    }
}

#[cfg(test)]
mod daily_board_cutoff_tests {
    use super::*;
    use scarlett_core::flow::{Board, Card, Phase, Stay, compute_flow};

    const CUTOFF: i64 = 100_000;

    fn report(entered: Option<(i64, &str)>) -> FlowReport {
        let board = Board {
            key: "work".to_owned(),
            phases: [
                ("review", PhaseKind::Resting),
                ("working", PhaseKind::Working),
                ("done", PhaseKind::Terminal),
            ]
            .into_iter()
            .map(|(key, kind)| Phase {
                key: key.to_owned(),
                kind,
            })
            .collect(),
        };
        let cards = entered
            .map(|(entered_ms, stage)| Card {
                id: "card".to_owned(),
                board: board.key.clone(),
                kind: None,
                history: vec![Stay {
                    stage: stage.to_owned(),
                    entered_ms,
                    exited_ms: None,
                }],
            })
            .into_iter()
            .collect::<Vec<_>>();
        compute_flow(
            &[board],
            &cards,
            &[],
            Window {
                since_ms: 0,
                until_ms: CUTOFF,
            },
        )
    }

    #[test]
    fn keeps_board_with_card_entering_at_cutoff() {
        let flow = report(Some((CUTOFF, "review")));
        assert_eq!(flow.boards[0].phases[0].dwell_ms, 0);
        assert_eq!(flow.boards[0].phases[0].load, 1);
        let boards = daily_boards(&[flow]);
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].completed.value, Some(0.0));
        assert_eq!(
            boards[0].load,
            vec![Station {
                phase: "review".to_owned(),
                cards: 1,
            }]
        );
    }

    #[test]
    fn retains_board_with_positive_dwell() {
        let flow = report(Some((CUTOFF - 1, "review")));
        assert_eq!(flow.boards[0].phases[0].dwell_ms, 1);
        let boards = daily_boards(&[flow]);
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].load[0].cards, 1);
    }

    #[test]
    fn excludes_empty_and_next_window_boards() {
        assert!(daily_boards(&[report(None)]).is_empty());
        assert!(daily_boards(&[report(Some((CUTOFF + 1, "review")))]).is_empty());
        assert!(daily_boards(&[]).is_empty());
    }

    #[test]
    fn keeps_completed_board_without_terminal_load() {
        let flow = report(Some((CUTOFF, "done")));
        assert_eq!(flow.boards[0].phases[2].load, 0);
        let boards = daily_boards(&[flow]);
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].completed.value, Some(1.0));
        assert!(boards[0].load.is_empty());
    }
}
