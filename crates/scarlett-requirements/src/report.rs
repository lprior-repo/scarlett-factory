use crate::check::Violation;
use crate::row::{Row, STATUSES, Status};
use crate::source::SOURCES;
use crate::text::count_in;
use std::collections::{BTreeMap, HashSet};

pub fn render(rows: &[Row]) -> String {
    format!("{}{}", area_table(rows), status_totals(rows))
}

pub fn categories(rows: &[Row], violations: &[Violation]) -> String {
    let broken: HashSet<&str> = violations.iter().map(|found| found.id.as_str()).collect();
    let mut out = format!(
        "{:<18} {:>6} {:>7} {:>8} {:>8} {:>8}\n",
        "category", "rows", "proven", "excluded", "pending", "invalid"
    );
    let mut totals = [0_usize; 5];
    for source in SOURCES {
        let mut cells = [0_usize; 5];
        for row in rows.iter().filter(|row| row.source == source) {
            let sound = !broken.contains(row.id.as_str());
            let column = match row.status {
                Status::Covered if sound => 1,
                Status::ApprovedExclusion if sound => 2,
                Status::Pending => 3,
                _ => 4,
            };
            for index in [0, column] {
                cells[index] += 1;
                totals[index] += 1;
            }
        }
        out.push_str(&category_line(source.name(), &cells));
    }
    out + &category_line("total", &totals)
}

fn category_line(name: &str, [rows, proven, excluded, pending, invalid]: &[usize; 5]) -> String {
    format!("{name:<18} {rows:>6} {proven:>7} {excluded:>8} {pending:>8} {invalid:>8}\n")
}

fn area_table(rows: &[Row]) -> String {
    let mut table: BTreeMap<(&str, &str), BTreeMap<Status, usize>> = BTreeMap::new();
    for row in rows {
        *table
            .entry((row.source.name(), row.area.as_str()))
            .or_default()
            .entry(row.status)
            .or_default() += 1;
    }
    let mut out = String::from(
        "by area: pending covered proposed-exclusion approved-exclusion defect total\n",
    );
    for ((source, area), counts) in &table {
        let cells: Vec<usize> = STATUSES
            .iter()
            .map(|status| count_in(counts, status))
            .collect();
        let total: usize = cells.iter().sum();
        out.push_str(&format!(
            "  {source}/{area}: {} {total}\n",
            cells
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    out
}

fn status_totals(rows: &[Row]) -> String {
    let parts: Vec<String> = STATUSES
        .iter()
        .map(|status| {
            format!(
                "{} {}",
                status.name(),
                rows.iter().filter(|row| row.status == *status).count()
            )
        })
        .collect();
    format!("total {} rows: {}\n", rows.len(), parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::{categories, status_totals};
    use crate::check::violation;
    use crate::extract::Extracted;
    use crate::row::{Row, Status};
    use crate::source::Source;

    #[test]
    fn totals_count_each_status() {
        let mut rows: Vec<Row> = (0..3)
            .map(|n| {
                Row::pending(&Extracted {
                    source: Source::RunApiApi,
                    key: n.to_string(),
                    area: "a".into(),
                    location: String::new(),
                    title: String::new(),
                })
            })
            .collect();
        rows[0].status = Status::Covered;
        assert_eq!(
            status_totals(&rows),
            "total 3 rows: pending 2, covered 1, proposed-exclusion 0, approved-exclusion 0, defect 0\n"
        );
    }

    #[test]
    fn a_covered_row_with_a_violation_is_not_counted_as_proven() {
        let row = |key: &str| Row {
            status: Status::Covered,
            ..Row::pending(&Extracted {
                source: Source::RunApiApi,
                key: key.into(),
                area: "a".into(),
                location: String::new(),
                title: String::new(),
            })
        };
        let shown = categories(
            &[row("a"), row("b")],
            &[violation("failed-test", "run-api-api:b", "t")],
        );
        let last: Vec<&str> = shown
            .lines()
            .last()
            .map(|line| line.split_whitespace().collect())
            .unwrap_or_default();
        assert_eq!(last, vec!["total", "2", "1", "0", "0", "1"]);
    }
}
