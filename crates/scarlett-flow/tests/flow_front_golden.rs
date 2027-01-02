use std::fmt::Write as _;

use scarlett_flow::check::check;
use scarlett_flow::expr;
use scarlett_flow::graph::Graph;
use scarlett_flow::program::Program;
use scarlett_flow::yaml;
use scarlett_flow::CheckedGraph;
use serde_json::{json, Value};

const GOLDEN: &str = include_str!("fixtures/flow_front_golden.txt");
const RECORD_ENV: &str = "SCARLETT_FLOW_GOLDEN_RECORD";
const SERIAL_BODY: &str = "{step: noop, for_each: {items: [1], parallel: false, max_iterations: 2}, config: \"${{ item }}\", join: any, budget: {max_firings: 1}}";

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        let wide = u128::from(self.next()) * u128::try_from(bound).unwrap_or(1);
        usize::try_from(wide >> 64).unwrap_or(0)
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items.get(self.below(items.len())).copied().unwrap_or("")
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Yaml,
    Expr,
    Graph,
}

struct Case {
    name: String,
    kind: Kind,
    text: String,
}

fn fnv(text: &str) -> u64 {
    text.bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn checked(graph: &CheckedGraph) -> Result<String, String> {
    let wire = serde_json::to_string(graph.graph()).map_err(|error| error.to_string())?;
    let programs = format!("{:?}", graph.programs());
    Ok(format!(
        "OK graph={:016x}/{} digest={} warnings={:?} programs={:016x}/{}",
        fnv(&wire),
        wire.len(),
        hex(&graph.digest()),
        graph.warnings(),
        fnv(&programs),
        graph.programs().len()
    ))
}

fn shorten(line: String) -> String {
    let line = line.replace('\n', "\\n");
    if line.len() <= 400 {
        return line;
    }
    let cut = (0..=300).rev().find(|at| line.is_char_boundary(*at)).unwrap_or(0);
    format!("{}...{:016x}/{}", &line[..cut], fnv(&line), line.len())
}

fn verdict(case: &Case) -> Result<String, String> {
    let line = match case.kind {
        Kind::Yaml => match yaml::load(&case.text) {
            Ok(graph) => checked(&graph)?,
            Err(error) => format!("ERR {error:?}"),
        },
        Kind::Expr => match expr::parse(&case.text) {
            Ok(parsed) => {
                let program = match Program::compile(&parsed) {
                    Ok(program) => format!("{program:?}"),
                    Err(error) => format!("E {error}"),
                };
                let tree = format!("{parsed:?}");
                format!(
                    "OK {:016x}/{} prog {:016x}/{}",
                    fnv(&tree),
                    tree.len(),
                    fnv(&program),
                    program.len()
                )
            }
            Err(error) => format!("ERR {error:?}"),
        },
        Kind::Graph => match serde_json::from_str::<Graph>(&case.text) {
            Err(_) => "UNDECODABLE".to_owned(),
            Ok(graph) => match check(graph) {
                Ok(graph) => checked(&graph)?,
                Err(issues) => format!("ERR {issues:?}"),
            },
        },
    };
    Ok(shorten(line))
}

fn push(cases: &mut Vec<Case>, name: String, kind: Kind, text: String) {
    cases.push(Case { name, kind, text });
}

fn node_count_cases(cases: &mut Vec<Case>) {
    for count in [1_usize, 1999, 2000, 2001] {
        let mut independent = String::from("nodes:\n");
        let mut forward = String::from("nodes:\n");
        let mut backward = String::from("nodes:\n");
        let mut scoped = String::from("scopes: [A, B]\nnodes:\n");
        let mut fresh_scoped = String::from("scopes: [A, B]\nnodes:\n");
        for index in 0..count {
            let _ = writeln!(independent, "  n{index}: {{}}");
            if index + 1 < count {
                let _ = writeln!(forward, "  n{index}: {{next: n{}}}", index + 1);
            } else {
                let _ = writeln!(forward, "  n{index}: {{}}");
            }
            if index == 0 {
                let _ = writeln!(backward, "  n0: {{}}");
            } else {
                let _ = writeln!(backward, "  n{index}: {{next: n{}}}", index - 1);
            }
            let scope = if index % 2 == 0 { "A" } else { "B" };
            let fresh = if index % 3 == 0 { ", fresh_workspace: true" } else { "" };
            let tail = if index + 1 < count { format!(", next: n{}", index + 1) } else { String::new() };
            let _ = writeln!(
                fresh_scoped,
                "  n{index}: {{step: noop, scope: {scope}, fresh_workspace: true{tail}}}"
            );
            if index + 1 < count {
                let _ = writeln!(
                    scoped,
                    "  n{index}: {{step: noop, scope: {scope}{fresh}, next: n{}}}",
                    index + 1
                );
            } else {
                let _ = writeln!(scoped, "  n{index}: {{step: noop, scope: {scope}{fresh}}}");
            }
        }
        push(cases, format!("nodes-independent-{count}"), Kind::Yaml, independent);
        push(cases, format!("nodes-forward-{count}"), Kind::Yaml, forward);
        push(cases, format!("nodes-backward-{count}"), Kind::Yaml, backward);
        push(cases, format!("nodes-scoped-{count}"), Kind::Yaml, scoped);
        push(cases, format!("nodes-fresh-scoped-{count}"), Kind::Yaml, fresh_scoped);
    }
}

fn expression_cases(cases: &mut Vec<Case>) {
    for count in 2044_usize..=2052 {
        let families = [
            ("sum", format!("1{}", "+1".repeat((count - 1) / 2))),
            ("spaced", "1 ".repeat(count)),
            ("dots", ".".repeat(count)),
            ("list", format!("[{}1]", "1,".repeat((count - 3) / 2))),
            ("negations", format!("{}1", "-".repeat(count - 1))),
            ("path", format!("input{}", ".a".repeat((count - 1) / 2))),
            ("open-string", format!("{}\"abc", ".".repeat(count))),
            ("unicode", format!("{}é", ".".repeat(count))),
        ];
        for (family, text) in families {
            push(cases, format!("expr-{family}-{count}"), Kind::Expr, text.clone());
            if family == "sum" || family == "spaced" {
                let quoted = serde_json::to_string(&text).unwrap_or_default();
                push(
                    cases,
                    format!("cond-{family}-{count}"),
                    Kind::Yaml,
                    format!("nodes: {{a: {{if: {quoted}}}}}\n"),
                );
                push(
                    cases,
                    format!("items-{family}-{count}"),
                    Kind::Yaml,
                    format!(
                        "nodes: {{s: {{step: noop, for_each: {{items: {quoted}, parallel: false, max_iterations: 2}}}}}}\n"
                    ),
                );
            }
        }
    }
    for size in 4094_usize..=4098 {
        let families = [
            ("letters", "a".repeat(size)),
            ("string", format!("\"{}\"", "x".repeat(size - 2))),
            ("blank-tail", format!("1{}", " ".repeat(size - 1))),
            ("wide", "é".repeat(size / 2)),
        ];
        for (family, text) in families {
            push(cases, format!("expr-bytes-{family}-{size}"), Kind::Expr, text);
        }
    }
    for depth in [1_usize, 63, 64, 65, 255, 256, 257, 1000] {
        push(
            cases,
            format!("expr-parens-{depth}"),
            Kind::Expr,
            format!("{}1{}", "(".repeat(depth), ")".repeat(depth)),
        );
        push(
            cases,
            format!("expr-lists-{depth}"),
            Kind::Expr,
            format!("{}1{}", "[".repeat(depth), "]".repeat(depth)),
        );
    }
}

fn redirect_cases(cases: &mut Vec<Case>) {
    for count in [1_usize, 2, 100, 4093, 4094] {
        for target in [0_usize, count - 1] {
            let mut targets = vec!["b"; count];
            targets[target] = "s";
            push(
                cases,
                format!("redirect-parallel-{count}-{target}"),
                Kind::Yaml,
                format!(
                    "nodes:\n  a: {{parallel: [{}]}}\n  s: {SERIAL_BODY}\n  b: {{join: any}}\n",
                    targets.join(",")
                ),
            );
        }
    }
    for count in [2044_usize, 2045, 2046, 2047] {
        let mut text = String::from("nodes:\n  a:\n    select:\n");
        for index in 0..count {
            let to = if index == 0 { "s" } else { "b" };
            let _ = writeln!(text, "      - {{to: {to}, when: \"true\"}}");
        }
        let _ = write!(text, "  s: {SERIAL_BODY}\n  b: {{join: any}}\n");
        push(cases, format!("redirect-select-{count}"), Kind::Yaml, text);
    }
}

fn scope_cycle_cases(cases: &mut Vec<Case>) {
    for scopes in 1_usize..=5 {
        for length in 1..=scopes {
            let mut list = Vec::new();
            for index in 0..scopes {
                let parent = if index < length {
                    Some((index + 1) % length)
                } else if index == length {
                    Some(0)
                } else {
                    None
                };
                let mut scope = json!({"name": format!("s{index}")});
                if let Some(parent) = parent {
                    scope["parent"] = json!(parent);
                }
                list.push(scope);
            }
            let graph = json!({
                "nodes": [{"name": "a", "scope": 0, "kind": "noop", "groups": []}],
                "edges": [],
                "scopes": list,
                "entries": [0]
            });
            push(cases, format!("scope-cycle-{scopes}-{length}"), Kind::Graph, graph.to_string());
        }
    }
    for scopes in [2_usize, 6, 7, 8] {
        let chain: Vec<Value> = (0..scopes)
            .map(|index| {
                if index == 0 {
                    json!({"name": "root"})
                } else {
                    json!({"name": format!("s{index}"), "parent": index - 1})
                }
            })
            .collect();
        let graph = json!({
            "nodes": [{"name": "a", "scope": scopes - 1, "kind": "noop", "groups": []}],
            "edges": [],
            "scopes": chain,
            "entries": [0]
        });
        push(cases, format!("scope-chain-{scopes}"), Kind::Graph, graph.to_string());
    }
}

fn quorum_cases(cases: &mut Vec<Case>) {
    for quorum in 0_usize..=4 {
        for sources in 0_usize..=3 {
            let mut text = String::from("nodes:\n");
            for index in 0..sources {
                let _ = writeln!(text, "  src{index}: {{step: noop, next: target}}");
            }
            let _ = writeln!(text, "  target: {{step: noop, join: {{quorum: {quorum}}}}}");
            push(cases, format!("quorum-{quorum}-{sources}"), Kind::Yaml, text);
        }
    }
    for quorum in 1_usize..=3 {
        push(
            cases,
            format!("quorum-entry-only-{quorum}"),
            Kind::Yaml,
            format!("nodes: {{n0: {{join: {{quorum: {quorum}}}}}}}\n"),
        );
        push(
            cases,
            format!("quorum-entry-block-{quorum}"),
            Kind::Yaml,
            format!("nodes:\n  n0:\n    join: {{quorum: {quorum}}}\n"),
        );
    }
}

fn random_workflow(rng: &mut Rng) -> String {
    let count = rng.below(7) + 1;
    let mut names: Vec<String> = (0..count).map(|index| format!("n{index}")).collect();
    for index in (1..names.len()).rev() {
        names.swap(index, rng.below(index + 1));
    }
    let scoped = rng.chance(60);
    let mut text = String::new();
    if scoped {
        text.push_str("scopes: [A, B]\n");
    }
    text.push_str("nodes:\n");
    for (index, name) in names.iter().enumerate() {
        let mut fields: Vec<String> = Vec::new();
        if rng.chance(60) {
            fields.push("step: noop".to_owned());
        }
        if scoped && rng.chance(70) {
            fields.push(format!("scope: {}", rng.pick(&["A", "B", "root"])));
        }
        match rng.below(10) {
            0..=2 => fields.push("join: any".to_owned()),
            3 | 4 => fields.push(format!("join: {{quorum: {}}}", rng.below(3) + 1)),
            _ => {}
        }
        if rng.chance(30) {
            fields.push("fresh_workspace: true".to_owned());
        }
        if rng.chance(25) {
            fields.push(format!("budget: {{max_firings: {}}}", rng.below(3) + 1));
        }
        let forward = |rng: &mut Rng| -> String {
            if index + 1 < names.len() && rng.chance(85) {
                names[index + 1 + rng.below(names.len() - index - 1)].clone()
            } else {
                names[rng.below(names.len())].clone()
            }
        };
        if index + 1 < names.len() || rng.chance(20) {
            let target = forward(rng);
            match rng.below(10) {
                0..=3 => fields.push(format!("next: {target}")),
                4 | 5 => {
                    let other = forward(rng);
                    fields.push(format!("parallel: [{target}, {{to: {other}, when: \"success()\"}}]"));
                }
                6..=8 => {
                    let other = forward(rng);
                    fields.push(format!(
                        "select: [{{to: {target}, when: \"success()\"}}, {{to: {other}}}]"
                    ));
                }
                _ => {
                    let other = forward(rng);
                    fields.push(format!("next: {{to: {other}, back: true}}"));
                }
            }
        }
        let _ = writeln!(text, "  {name}: {{{}}}", fields.join(", "));
    }
    text
}

fn random_cases(cases: &mut Vec<Case>) {
    let mut rng = Rng(0x5eed_f10f_0001);
    for index in 0..160 {
        let text = random_workflow(&mut rng);
        push(cases, format!("random-workflow-{index}"), Kind::Yaml, text);
    }
    let reported = "scopes: [A]\nnodes:\n  n1: {scope: A, next: n2}\n  n2: {step: noop, fresh_workspace: true, next: n0}\n  n0: {step: noop, scope: A}\n";
    push(cases, "reentry-reported".to_owned(), Kind::Yaml, reported.to_owned());
    let mut scope_rng = Rng(0x5eed_f10f_0002);
    for index in 0..30 {
        let scopes = scope_rng.below(5) + 1;
        let mut list = Vec::new();
        for scope in 0..scopes {
            let mut entry = json!({"name": format!("s{scope}")});
            if scope > 0 || scope_rng.chance(30) {
                entry["parent"] = json!(scope_rng.below(scopes + 1));
            }
            list.push(entry);
        }
        let nodes = scope_rng.below(4) + 1;
        let graph = json!({
            "nodes": (0..nodes).map(|node| json!({
                "name": format!("n{node}"),
                "scope": scope_rng.below(scopes + 1),
                "kind": "noop",
                "groups": []
            })).collect::<Vec<_>>(),
            "edges": [],
            "scopes": list,
            "entries": [0]
        });
        push(cases, format!("random-scope-graph-{index}"), Kind::Graph, graph.to_string());
    }
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    node_count_cases(&mut cases);
    expression_cases(&mut cases);
    redirect_cases(&mut cases);
    scope_cycle_cases(&mut cases);
    quorum_cases(&mut cases);
    random_cases(&mut cases);
    cases
}

fn render() -> Result<String, String> {
    let mut out = String::new();
    for case in cases() {
        let _ = writeln!(out, "{}\t{}", case.name, verdict(&case)?);
    }
    Ok(out)
}

#[test]
fn verdicts_errors_positions_and_digests_match_the_recorded_baseline() -> Result<(), String> {
    let rendered = render()?;
    if let Ok(path) = std::env::var(RECORD_ENV) {
        std::fs::write(path, &rendered).map_err(|error| error.to_string())?;
        return Ok(());
    }
    assert!(GOLDEN.lines().count() >= 300, "golden file is too small");
    let recorded: Vec<&str> = GOLDEN.lines().collect();
    let actual: Vec<&str> = rendered.lines().collect();
    assert_eq!(recorded.len(), actual.len(), "case count changed");
    for (expected, found) in recorded.iter().zip(&actual) {
        assert_eq!(expected, found);
    }
    Ok(())
}
