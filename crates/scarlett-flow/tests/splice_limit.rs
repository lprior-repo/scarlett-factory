use scarlett_flow::{
    check,
    engine::{
        Admission, Command, ErrorKind, Event, Out, Outcome, Record, State, Status, apply, start,
    },
    graph::{Graph, Node, NodeId, Permission},
    ids::FiringId,
    limits::MAX_PAYLOAD_BYTES,
    splice::Splice,
};
use serde_json::Value;
use std::rc::Rc;

fn root(node: Node) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    }
}

fn awaiting_admission() -> (State, FiringId) {
    let mut producer = Node::new("producer");
    producer.splice = Permission::Append;
    let state = start(check(root(producer)).expect("valid producer"));
    let (state, _) = apply(state, Event::default(), Out::default());
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = FiringId::new(1);
    assert_eq!(
        out.commands,
        [Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );
    (state, firing)
}

fn append(pieces: Vec<Graph>) -> Outcome {
    let mut outcome = Outcome::new(Status::Success, Value::Null);
    outcome.splice = Some(Splice {
        mode: Permission::Append,
        pieces,
    });
    outcome
}

fn rejected(state: State, event: Event) -> State {
    let (state, out) = apply(state, event, Out::default());
    assert_eq!(
        out.records,
        [
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    assert_eq!(state.live().graph().nodes.len(), 1);
    state
}

#[test]
fn skip_rejects_and_releases_shared_deep_configs_in_original() {
    let (state, firing) = awaiting_admission();
    let mut value = Value::Null;
    for _ in 0..10_000 {
        value = Value::Array(vec![value]);
    }
    let config = Rc::new(value);
    let retained = Rc::downgrade(&config);
    let mut first = Node::new("first");
    let mut second = Node::new("second");
    first.config = Rc::clone(&config);
    second.config = config;
    let original = append(vec![root(Node::new("plain")), root(first), root(second)]);
    let mut outcome = Outcome::new(Status::Skipped, Value::Null);
    outcome.original = Some(Box::new(original));
    rejected(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Skip(outcome),
        },
    );
    assert!(retained.upgrade().is_none());
}

#[test]
fn oversized_splice_rejects_the_whole_event_and_leaves_firing_open() {
    let (state, firing) = awaiting_admission();
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let mut child = Node::new("child");
    child.config = Rc::new(Value::String("x".repeat(MAX_PAYLOAD_BYTES - 2)));
    let finished = |outcome| Event::Finished {
        firing,
        attempt: 1,
        outcome,
    };
    let state = rejected(state, finished(append(vec![root(child)])));
    let (_, out) = apply(
        state,
        finished(Outcome::new(Status::Success, Value::Null)),
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command,
        Command::Resolve { firing: id, attempt: 1, .. } if *id == firing
    )));
}
