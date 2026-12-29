use serde_json::{Value, json};
use std::io::{self, Write};

struct Case {
    id: String,
    scenario: Value,
    yaml: String,
}

fn workflow(
    items: &[i32],
    parallel: usize,
    fail_fast: bool,
    nested: bool,
    cleanup: bool,
    join: &str,
) -> String {
    let values = serde_json::to_string(items).unwrap_or_else(|_| "[]".to_owned());
    let nested_yaml = if nested {
        "\n  nested:\n    for_each:\n      items: [10, 20]\n      max_parallel: 1\n    do: leaf"
    } else {
        ""
    };
    let cleanup_yaml = if cleanup {
        "\n  cleanup:\n    run: cleanup\n    run_on_cancel: true"
    } else {
        ""
    };
    format!(
        "name: fanout\nentry: fan\nnodes:\n  fan:\n    for_each:\n      items: {values}\n      max_parallel: {parallel}\n      fail_fast: {fail_fast}\n    do: work\n  work:\n    run: record\n  join:\n    join: {join}\n    run: join{nested_yaml}{cleanup_yaml}\n"
    )
}

fn plan(
    name: String,
    count: usize,
    failure: Option<usize>,
    cancel: Option<usize>,
    simultaneous: bool,
) -> Value {
    let mut events = vec![json!({"type":"start", "key":name})];
    if simultaneous {
        let copies: Vec<String> = (0..count).map(|i| format!("build#{i}")).collect();
        let outputs: Vec<Value> = (0..count)
            .map(|i| json!({"index":i,"value":i,"failure":failure==Some(i)}))
            .collect();
        events.push(json!({"type":"step_complete","copies":copies,"outputs":outputs,"failure_index":failure}));
        if let Some(after) = cancel {
            events.push(json!({"type":"scope_cancel","scope":"fan","after":after}));
        }
    } else {
        for i in 0..count {
            events.push(json!({"type":"step_complete","copy":format!("build#{i}"),"output":{"index":i,"value":i},"failure":failure==Some(i)}));
            if cancel == Some(i + 1) {
                events.push(json!({"type":"scope_cancel","scope":"fan","after":i+1}));
            }
        }
    }
    events.push(json!({"type":"drain"}));
    json!({"name":name,"event_plan":events})
}

fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut serial = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    for region_len in 1..=3usize {
        for count in [0usize, 1, 2, 3, 5, 8] {
            for parallel in [0usize, 1, 2, 4, 8] {
                let last = count.checked_sub(1);
                for failure in [
                    None,
                    (count > 0).then_some(0),
                    (count > 2).then_some(count / 2),
                    last,
                ] {
                    for cancel in [None, (count > 1).then_some(1), last] {
                        for join in ["all", "any", "quorum"] {
                            let name = format!(
                                "fanout_r{region_len}_n{count}_p{parallel}_f{}_c{}_j{join}",
                                failure.map_or(9, |x| x),
                                cancel.map_or(9, |x| x)
                            );
                            let items: Vec<i32> = (0..count as i32).collect();
                            let nested = region_len > 1;
                            let simultaneous = region_len == 3;
                            let scenario = plan(name, count, failure, cancel, simultaneous);
                            let yaml = workflow(
                                &items,
                                parallel,
                                failure.is_some(),
                                nested,
                                cancel.is_some(),
                                join,
                            );
                            if seen.insert(format!("{yaml}\n{scenario}")) {
                                out.push(Case {
                                    id: format!("fanout-generated-{serial:04}"),
                                    scenario,
                                    yaml,
                                });
                                serial += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    for case in cases() {
        serde_json::to_writer(
            &mut output,
            &json!({"id":case.id,"family":"fanout","kind":"fanout","input":{"yaml":case.yaml,"scenario":case.scenario}}),
        )?;
        output.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::cases;
    use std::collections::BTreeSet;
    #[test]
    fn broad_unique_inputs() {
        let cases = cases();
        assert!(cases.len() >= 500);
        let ids: BTreeSet<_> = cases.iter().map(|c| &c.id).collect();
        let payloads: BTreeSet<String> = cases
            .iter()
            .map(|c| format!("{}\n{}", c.yaml, c.scenario))
            .collect();
        assert_eq!(ids.len(), cases.len());
        assert_eq!(payloads.len(), cases.len());
    }
}
