use scarlett_flow::check;
use scarlett_flow::engine::{
    Admission, Choice, Command, Event, Out, Outcome, Rules, RulesVersion, Status, apply, start,
};
use scarlett_flow::graph::{Graph, Node, NodeId};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

fn rows(keys: &[Value]) -> Value {
    Value::Array(
        keys.iter()
            .enumerate()
            .map(|(index, key)| json!({"k": key, "i": index}))
            .collect(),
    )
}

fn sorted_indices(begin: impl FnOnce(Value) -> Event, keys: &[Value]) -> Vec<u64> {
    let mut node = Node::new("s");
    node.config = Rc::new(json!({"v": "${{ sort_by_key(params.items, 'k') }}"}));
    let graph = Graph {
        nodes: vec![node],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    let mut state = start(check(graph).expect("graph"));
    let mut out = Out::default();
    let mut seen = None;
    (state, out) = apply(state, begin(json!({"params": {"items": rows(keys)}})), out);
    let mut queue: VecDeque<Command> = std::mem::take(&mut out.commands).into();
    while let Some(command) = queue.pop_front() {
        let events = match command {
            Command::Admit { firing, attempt } => vec![Event::Admitted {
                firing,
                attempt,
                decision: Admission::Admit,
            }],
            Command::Start {
                firing,
                attempt,
                config,
                ..
            } => {
                seen = Some(config["v"].clone());
                vec![
                    Event::StepStarted { firing, attempt },
                    Event::Finished {
                        firing,
                        attempt,
                        outcome: Outcome::new(Status::Success, Value::Null),
                    },
                ]
            }
            Command::Resolve {
                firing,
                attempt,
                groups,
                ..
            } => vec![Event::Routed {
                firing,
                attempt,
                choices: groups
                    .iter()
                    .map(|proposal| Choice {
                        group: proposal.group,
                        edge: None,
                        draw: None,
                        reason: None,
                        blocked: false,
                    })
                    .collect(),
            }],
            _ => Vec::new(),
        };
        for event in events {
            (state, out) = apply(state, event, out);
            queue.extend(std::mem::take(&mut out.commands));
        }
    }
    let sorted = seen.expect("step configured");
    sorted
        .as_array()
        .expect("list")
        .iter()
        .map(|row| row["i"].as_u64().expect("index"))
        .collect()
}

fn under(version: u32) -> impl FnOnce(Value) -> Event {
    move |context| {
        Event::started(
            Rules::from_version(RulesVersion(version)).expect("supported"),
            Rc::new(context),
            None,
            0,
            1,
        )
    }
}

fn near_two_pow_53(count: usize) -> Vec<Value> {
    let base: i64 = 1 << 53;
    (0..count)
        .map(|index| match index % 4 {
            0 => json!(base + (index as i64 % 3)),
            1 => json!((base + (index as i64 % 3)) as f64),
            2 => json!(base - 1 + (index as i64 % 2)),
            _ => json!(((base + (index as i64 % 5)) as f64)),
        })
        .collect()
}

#[test]
fn the_newest_rules_sort_integers_and_floats_near_two_pow_53_exactly() {
    let keys = near_two_pow_53(90);
    let order = sorted_indices(under(3), &keys);
    assert_eq!(order.len(), keys.len());
    let mut expected: Vec<usize> = (0..keys.len()).collect();
    expected.sort_by(|a, b| exact(&keys[*a], &keys[*b]).then(a.cmp(b)));
    let expected: Vec<u64> = expected.into_iter().map(|index| index as u64).collect();
    assert_eq!(order, expected);
}

fn exact(left: &Value, right: &Value) -> std::cmp::Ordering {
    let wide = |value: &Value| -> (i128, i128) {
        match value.as_i64() {
            Some(integer) => (i128::from(integer), 0),
            None => {
                let float = value.as_f64().expect("number");
                (float.trunc() as i128, (float.fract() * 1e6) as i128)
            }
        }
    };
    wide(left).cmp(&wide(right))
}

#[test]
fn a_run_under_version_two_keeps_the_original_sort_on_inputs_it_could_sort() {
    let keys = [json!(3), json!(1.5), json!(2), json!(1)];
    assert_eq!(sorted_indices(under(2), &keys), vec![3, 1, 2, 0]);
    assert_eq!(sorted_indices(under(3), &keys), vec![3, 1, 2, 0]);
}

#[test]
fn the_original_and_newest_rules_disagree_where_f64_rounding_ties_distinct_integers() {
    let keys = [json!((1_i64 << 53) + 1), json!(9007199254740992.0_f64)];
    assert_eq!(sorted_indices(under(2), &keys), vec![0, 1]);
    assert_eq!(sorted_indices(under(3), &keys), vec![1, 0]);
}

#[test]
fn the_newest_rules_never_panic_and_match_an_exact_reference_on_random_near_boundary_keys() {
    let base: i64 = 1 << 53;
    let mut seed: u64 = 12345;
    for round in 0..300_usize {
        let keys: Vec<Value> = (0..21 + round % 60)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let offset = ((seed >> 33) % 6) as i64;
                if (seed >> 20) % 2 == 0 {
                    json!(base + offset)
                } else {
                    json!((base + offset) as f64)
                }
            })
            .collect();
        let mut expected: Vec<usize> = (0..keys.len()).collect();
        expected.sort_by(|a, b| exact(&keys[*a], &keys[*b]).then(a.cmp(b)));
        let expected: Vec<u64> = expected.into_iter().map(|index| index as u64).collect();
        assert_eq!(sorted_indices(under(3), &keys), expected, "round {round}");
    }
}
