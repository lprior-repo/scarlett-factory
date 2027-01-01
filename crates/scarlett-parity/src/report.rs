use crate::extract::SourceSet;
use crate::manifest::Manifest;
use crate::row::{Row, STATUSES, Status};
use crate::source::SOURCES;
use crate::text::count_in;
use std::collections::BTreeMap;

pub fn render(rows: &[Row], manifest: &Manifest, live: &[SourceSet]) -> String {
    let mut out = String::new();
    out.push_str("source counts: ledger rows, manifest count, independent source count\n");
    for source in SOURCES {
        let ledger = rows.iter().filter(|row| row.source == source).count();
        let manifest_count = count_in(&manifest.counts, &source);
        let independent = live.iter().find(|set| set.source == source).map_or("not scanned".to_string(), |set| set.rows.len().to_string());
        out.push_str(&format!("  {:<18} ledger {ledger:>5}  manifest {manifest_count:>5}  source {independent}\n", source.name()));
    }
    out.push_str(&area_table(rows));
    out.push_str(&status_totals(rows));
    out
}

fn area_table(rows: &[Row]) -> String {
    let mut table: BTreeMap<(&str, &str), BTreeMap<Status, usize>> = BTreeMap::new();
    for row in rows {
        *table.entry((row.source.name(), row.area.as_str())).or_default().entry(row.status).or_default() += 1;
    }
    let mut out = String::from("by area: pending covered proposed-exclusion approved-exclusion defect total\n");
    for ((source, area), counts) in &table {
        let cells: Vec<usize> = STATUSES.iter().map(|status| count_in(counts, status)).collect();
        let total: usize = cells.iter().sum();
        out.push_str(&format!("  {source}/{area}: {} {total}\n", cells.iter().map(usize::to_string).collect::<Vec<_>>().join(" ")));
    }
    out
}

fn status_totals(rows: &[Row]) -> String {
    let parts: Vec<String> = STATUSES
        .iter()
        .map(|status| format!("{} {}", status.name(), rows.iter().filter(|row| row.status == *status).count()))
        .collect();
    format!("total {} rows: {}\n", rows.len(), parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::status_totals;
    use crate::extract::Extracted;
    use crate::row::{Row, Status};
    use crate::source::Source;

    #[test]
    fn totals_count_each_status() {
        let mut rows: Vec<Row> = (0..3).map(|n| Row::pending(&Extracted { source: Source::FabroApi, key: n.to_string(), area: "a".into(), location: String::new(), title: String::new() })).collect();
        rows[0].status = Status::Covered;
        assert_eq!(status_totals(&rows), "total 3 rows: pending 2, covered 1, proposed-exclusion 0, approved-exclusion 0, defect 0\n");
    }
}
