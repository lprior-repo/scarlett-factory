use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use scarlett_core::daily::cadence::{
    CadenceReview, ReviewCadence, ReviewNumber, SignalState, bounds, default_decisions,
};
use scarlett_core::daily::{DailyReport, Measure};
use sqlx::PgPool;

const NUMBERS: &str = "WITH runs AS (
    SELECT at >= $4 AS current,count(*) AS ended,count(*) FILTER (WHERE outcome='complete') AS complete,
      CASE WHEN count(cost_usd)=count(*) THEN sum(cost_usd)::float8 END AS cost
    FROM scarlett.event WHERE kind='run_end' AND org_id=$1 AND factory_project_id=$2 AND at >= $3 AND at < $5 GROUP BY 1),
  published AS (SELECT at >= $4 AS current,count(*) AS cards FROM (SELECT min(at) AS at FROM scarlett.event
      WHERE kind='publish' AND org_id=$1 AND factory_project_id=$2 GROUP BY work_item_id) p
    WHERE at >= $3 AND at < $5 GROUP BY 1),
  landed AS (SELECT landed_at >= $4 AS current,count(DISTINCT work_item_id) AS cards FROM public.factory_work_item_landings
    WHERE org_id=$1 AND factory_project_id=$2 AND landed_at >= $3 AND landed_at < $5 GROUP BY 1)
  SELECT COALESCE(r.ended,0),COALESCE(r.complete,0),CASE WHEN r.ended IS NULL THEN 0::float8 ELSE r.cost END,
    COALESCE(p.cards,0),COALESCE(l.cards,0)
  FROM (VALUES (false),(true)) w(current) LEFT JOIN runs r USING (current) LEFT JOIN published p USING (current)
    LEFT JOIN landed l USING (current) ORDER BY w.current";

type Totals = (i64, i64, Option<f64>, i64, i64);

pub(super) async fn reviews<Z: TimeZone>(
    pool: &PgPool, org: &str, project: &str, date: NaiveDate, at: DateTime<Utc>, zone: &Z,
    first: Option<DateTime<Utc>>, report: &DailyReport,
) -> Result<Vec<CadenceReview>, sqlx::Error> {
    let mut reviews = Vec::with_capacity(ReviewCadence::ALL.len());
    for cadence in ReviewCadence::ALL {
        let Some((previous, from, to)) = bounds(cadence, date, at, zone) else { continue };
        let totals: Vec<Totals> = sqlx::query_as(NUMBERS).bind(org).bind(project)
            .bind(previous).bind(from).bind(to).fetch_all(pool).await?;
        let recorded = [first.is_some_and(|first| first < from), first.is_some_and(|first| first < to)];
        let mut review = CadenceReview {
            cadence, from, to, numbers: numbers(&totals, recorded), findings: findings(cadence, report),
            decisions: default_decisions(cadence),
        };
        let saved: Vec<(String, String)> = sqlx::query_as("SELECT decision_id,decision FROM public.factory_review_decisions
            WHERE org_id=$1 AND factory_project_id=$2 AND cadence=$3 AND review_from=$4 AND review_to=$5")
            .bind(org).bind(project).bind(cadence.key()).bind(from).bind(to).fetch_all(pool).await?;
        for (id, decision) in saved {
            if let Some(item) = review.decisions.iter_mut().find(|item| item.id == id) {
                item.recorded = Some(decision);
            }
        }
        reviews.push(review);
    }
    Ok(reviews)
}

fn numbers(totals: &[Totals], recorded: [bool; 2]) -> Vec<ReviewNumber> {
    let number = |label: &str, unit: &str, value: fn(&Totals) -> Option<f64>| {
        let periods: Vec<_> = totals.iter().zip(recorded)
            .map(|(total, recorded)| if recorded { value(total) } else { None }).collect();
        ReviewNumber::from_measure(label, Measure::of(&periods), unit)
    };
    vec![
        number("Merged work items", "items", |total| Some(total.4 as f64)),
        number("Published work items", "items", |total| Some(total.3 as f64)),
        number("Runs ended", "runs", |total| Some(total.0 as f64)),
        number("Run success", "%", |total| (total.0 > 0).then(|| total.1 as f64 * 100.0 / total.0 as f64)),
        number("Recorded cost", "USD", |total| total.2),
    ]
}

fn findings(cadence: ReviewCadence, report: &DailyReport) -> Vec<String> {
    match cadence {
        ReviewCadence::Hourly => count(report.budget_signals.len(), "budget alerts are open"),
        ReviewCadence::Daily => [
            count(report.decisions.pending_budgets.len(), "budget approvals are waiting"),
            count(report.decisions.aged_items.len(), "aged work items need an owner decision"),
        ].concat(),
        _ => report.anti_patterns.iter().filter(|signal| signal.state == SignalState::Warning)
            .map(|signal| format!("{}: {}", signal.label, signal.evidence.join("; "))).collect(),
    }
}

fn count(items: usize, text: &str) -> Vec<String> {
    if items == 0 { Vec::new() } else { vec![format!("{items} {text}")] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_before_the_log_began_are_unknown_instead_of_zero() {
        let totals = [(0, 0, Some(0.0), 0, 0), (4, 3, None, 2, 1)];
        let numbers = numbers(&totals, [false, true]);
        let find = |label: &str| numbers.iter().find(|number| number.label == label)
            .map(|number| (number.value, number.change));
        assert_eq!(find("Merged work items"), Some((Some(1.0), None)));
        assert_eq!(find("Run success"), Some((Some(75.0), None)));
        assert_eq!(find("Recorded cost"), Some((None, None)));
    }
}
