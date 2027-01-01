use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::operations::{Operation, Slice, Upstream, template_matches};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SLICE_COUNTS: [(&str, usize); 39] = [
    ("FB01", 11),
    ("FB02", 13),
    ("FB03", 10),
    ("FB04", 13),
    ("FB05", 14),
    ("FB06", 8),
    ("FB07", 9),
    ("FB08", 10),
    ("FB09", 9),
    ("FB10", 13),
    ("FB11", 7),
    ("FB12", 10),
    ("FB13", 8),
    ("FB14", 6),
    ("FB15", 9),
    ("FB16", 7),
    ("FB17", 8),
    ("MA01", 14),
    ("MA02", 23),
    ("MA03", 12),
    ("MA04", 31),
    ("MA05", 26),
    ("MA06", 37),
    ("MA07", 31),
    ("MA08", 11),
    ("MA09", 20),
    ("MA10", 36),
    ("MA11", 39),
    ("MA12", 21),
    ("MA13", 21),
    ("MA14", 31),
    ("MA15", 36),
    ("MA16", 22),
    ("MA17", 8),
    ("MA18", 13),
    ("MA19", 12),
    ("MA20", 7),
    ("MA21", 7),
    ("MA22", 7),
];

struct LedgerRow {
    upstream: Upstream,
    method: String,
    path: String,
    title: String,
}

fn ledger_rows() -> TestResult<Vec<LedgerRow>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/parity");
    let mut rows = Vec::new();
    for (directory, upstream, prefix) in [
        ("fabro-api", Upstream::Fabro, ""),
        ("mastra-routes", Upstream::Mastra, "/api"),
    ] {
        for entry in std::fs::read_dir(root.join(directory))? {
            let path = entry?.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("txt") {
                continue;
            }
            for line in std::fs::read_to_string(&path)?.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let fields: Vec<&str> = line.split(" | ").collect();
                let id = fields
                    .first()
                    .ok_or_else(|| format!("{}: empty row", path.display()))?;
                let title = fields
                    .get(4)
                    .ok_or_else(|| format!("{}: short row {line}", path.display()))?;
                let (_, operation) = id
                    .split_once(':')
                    .ok_or_else(|| format!("{}: no source in {id}", path.display()))?;
                let (method, route) = operation
                    .split_once(' ')
                    .ok_or_else(|| format!("{}: no method in {id}", path.display()))?;
                rows.push(LedgerRow {
                    upstream,
                    method: method.into(),
                    path: format!("{prefix}{route}"),
                    title: (*title).into(),
                });
            }
        }
    }
    Ok(rows)
}

#[test]
fn table_has_exactly_165_fabro_and_465_mastra_rows() {
    let count = |upstream| {
        Operation::all()
            .filter(|operation| operation.upstream == upstream)
            .count()
    };
    assert_eq!(count(Upstream::Fabro), 165);
    assert_eq!(count(Upstream::Mastra), 465);
    assert_eq!(Operation::all().count(), 630);
}

#[test]
fn table_has_no_duplicate_method_and_path() {
    let mut seen = BTreeSet::new();
    for operation in Operation::all() {
        let key = (operation.verb.id(), operation.path);
        assert!(seen.insert(key), "duplicate {key:?}");
    }
    let mut verbs_by_path: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for operation in Operation::all() {
        verbs_by_path
            .entry(operation.path)
            .or_default()
            .insert(operation.verb.id());
    }
    for (path, verbs) in verbs_by_path {
        assert!(
            !verbs.contains("ALL") || verbs.len() == 1,
            "{path} mixes ALL with {verbs:?}"
        );
    }
}

#[test]
fn table_rows_belong_to_their_upstream_slice_family() {
    for operation in Operation::all() {
        let fabro = operation.slice.id().starts_with("FB");
        assert_eq!(
            fabro,
            operation.upstream == Upstream::Fabro,
            "{}",
            operation.name
        );
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for operation in Operation::all() {
        *counts.entry(operation.slice.id()).or_default() += 1;
    }
    for slice in Slice::ALL {
        let expected = SLICE_COUNTS
            .iter()
            .find(|(id, _)| *id == slice.id())
            .map(|(_, count)| *count);
        assert_eq!(counts.get(slice.id()).copied(), expected, "{}", slice.id());
    }
}

#[test]
fn table_matches_the_parity_ledger_exactly() -> TestResult {
    let ledger = ledger_rows()?;
    assert_eq!(
        ledger
            .iter()
            .filter(|row| row.upstream == Upstream::Fabro)
            .count(),
        165
    );
    assert_eq!(
        ledger
            .iter()
            .filter(|row| row.upstream == Upstream::Mastra)
            .count(),
        465
    );
    let expected: BTreeSet<(&str, &str, &str)> = ledger
        .iter()
        .map(|row| (row.upstream.id(), row.method.as_str(), row.path.as_str()))
        .collect();
    let actual: BTreeSet<(&str, &str, &str)> = Operation::all()
        .map(|operation| (operation.upstream.id(), operation.verb.id(), operation.path))
        .collect();
    let missing: Vec<_> = expected.difference(&actual).collect();
    let extra: Vec<_> = actual.difference(&expected).collect();
    assert!(missing.is_empty(), "in ledger, not in table: {missing:?}");
    assert!(extra.is_empty(), "in table, not in ledger: {extra:?}");
    for row in ledger.iter().filter(|row| row.upstream == Upstream::Fabro) {
        let operation = Operation::all()
            .find(|operation| operation.verb.id() == row.method && operation.path == row.path)
            .ok_or_else(|| format!("{} {} missing", row.method, row.path))?;
        assert_eq!(operation.name, row.title, "{} {}", row.method, row.path);
    }
    Ok(())
}

#[test]
fn path_templates_match_whole_segments_only() {
    assert!(template_matches(
        "/api/v1/runs/{id}",
        "/api/v1/runs/example"
    ));
    assert!(template_matches(
        "/api/agents/:agentId/model",
        "/api/agents/a/model"
    ));
    assert!(!template_matches("/api/v1/runs/{id}", "/api/v1/runs/"));
    assert!(!template_matches("/api/v1/runs/{id}", "/api/v1/runs/a/b"));
    assert!(!template_matches("/api/v1/runs", "/api/v1/runs/a"));
}
