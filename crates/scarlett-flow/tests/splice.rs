use scarlett_flow::{check, engine::*, graph::*, ids::FiringId, splice::Splice};
use serde_json::json;

fn roots(nodes: Vec<Node>) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        entries: (0..nodes.len() as u32).map(NodeId::new).collect(),
        nodes,
        ..Graph::default()
    }
}

fn producer(name: &str, permission: Permission) -> Node {
    let mut node = Node::new(name);
    node.splice = permission;
    node
}

fn piece(name: &str) -> Graph {
    roots(vec![Node::new(name)])
}

fn chain(first: Node, last: Node) -> Graph {
    let mut graph = roots(vec![first, last]);
    graph.entries.truncate(1);
    graph.nodes[0]
        .groups
        .push(Group::first(vec![EdgeId::new(0)]));
    graph
        .edges
        .push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)));
    graph
}

fn splice(mode: Permission, pieces: Vec<Graph>) -> Outcome {
    let mut outcome = Outcome::new(Status::Success, json!("producer output"));
    outcome.splice = Some(Splice { mode, pieces });
    outcome
}

#[track_caller]
fn turn(state: State, event: Event) -> (State, Out) {
    let (state, out) = apply(state, event, Out::default());
    assert!(state.errors().is_empty(), "{:?}", out.records);
    (state, out)
}

#[track_caller]
fn admissions<const N: usize>(out: &Out) -> [FiringId; N] {
    let mut requests = out.commands.iter().filter_map(|command| match command {
        Command::Admit {
            firing: Some(id),
            attempt: 1,
        } => Some(*id),
        Command::Admit { .. } | Command::Start { .. } => panic!("unexpected {command:?}"),
        _ => None,
    });
    let ids = std::array::from_fn(|_| requests.next().expect("missing admission"));
    assert_eq!(requests.next(), None, "{:?}", out.commands);
    ids
}

fn begin<const N: usize>(graph: Graph) -> (State, [FiringId; N]) {
    let (state, out) = turn(
        start(check(graph).expect("valid fixture")),
        Event::default(),
    );
    assert_eq!(
        out.commands,
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    (state, admissions(&out))
}

#[track_caller]
fn launch(state: State, firing: FiringId, attempt: u32, name: &str) -> State {
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        },
    );
    assert!(
        out.commands.iter().any(|command| matches!(command,
            Command::Start { firing: id, attempt: n, node, scope, .. }
                if (*id, *n) == (firing, attempt)
                    && state.live().graph().nodes[node.as_usize()].name == name
                    && state.live().graph().nodes[node.as_usize()].scope == *scope
        )),
        "{:?}",
        out.commands
    );
    turn(state, Event::StepStarted { firing, attempt }).0
}

fn running(permission: Permission) -> (State, FiringId) {
    let (state, [id]) = begin(roots(vec![producer("producer", permission)]));
    (launch(state, id, 1, "producer"), id)
}

#[track_caller]
fn complete(state: State, firing: FiringId, attempt: u32, outcome: Outcome) -> (State, Out) {
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt,
            outcome,
        },
    );
    let [] = admissions(&out);
    assert!(!out.records.iter().any(|record| matches!(record,
        Record::Emitted { token, .. } if token.from == firing
    )));
    let groups = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve {
                firing: id,
                attempt: n,
                groups,
                ..
            } if (*id, *n) == (firing, attempt) => Some(groups),
            _ => None,
        })
        .expect("missing resolve");
    let choices = groups
        .iter()
        .map(|group| Choice {
            group: group.group,
            edge: group.candidates.first().map(|candidate| candidate.edge),
            draw: None,
            reason: None,
            blocked: false,
        })
        .collect();
    turn(
        state,
        Event::Routed {
            firing,
            attempt,
            choices,
        },
    )
}

fn succeed(state: State, firing: FiringId) -> (State, Out) {
    complete(
        state,
        firing,
        1,
        Outcome::new(Status::Success, json!("done")),
    )
}

fn rejected(state: State, firing: FiringId, outcome: Outcome) -> State {
    let before = state.live().counters();
    let (state, out) = complete(state, firing, 1, outcome);
    let [] = admissions(&out);
    assert_eq!(state.live().counters(), before);
    let failure = state
        .result_outcome(NodeId::new(0))
        .expect("producer failure");
    assert_eq!(failure.status, Status::Failure);
    assert_eq!(failure.class.as_deref(), Some("invalid_splice"));
    assert!(state.finished());
    state
}

#[test]
fn no_splice_routes_directly_even_when_permission_is_denied() {
    let graph = chain(producer("producer", Permission::Deny), Node::new("next"));
    let (state, [id]) = begin(graph);
    let (state, out) = succeed(launch(state, id, 1, "producer"), id);
    let [next] = admissions(&out);
    let (state, _) = succeed(launch(state, next, 1, "next"), next);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}

#[test]
fn denied_producer_cannot_append_a_valid_piece() {
    let (state, id) = running(Permission::Deny);
    let state = rejected(state, id, splice(Permission::Append, vec![piece("audit")]));
    assert_eq!(state.status(), RunStatus::Failed);
}

#[test]
fn append_permission_cannot_request_replacement() {
    let (state, id) = running(Permission::Append);
    rejected(
        state,
        id,
        splice(Permission::ReplacePending, vec![piece("audit")]),
    );
}

#[test]
fn append_permission_cannot_delegate_replacement_to_a_child() {
    let (state, id) = running(Permission::Append);
    let child = roots(vec![producer("child", Permission::ReplaceOwn)]);
    rejected(state, id, splice(Permission::Append, vec![child]));
}

#[test]
fn appended_name_must_not_collide_with_the_live_graph() {
    let (state, id) = running(Permission::Append);
    rejected(
        state,
        id,
        splice(Permission::Append, vec![piece("producer")]),
    );
}

fn retry(state: State, firing: FiringId, outcome: Outcome) -> State {
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    assert!(matches!(out.commands.as_slice(),
        [Command::Retry { firing: id, attempt: 1, .. }] if *id == firing
    ));
    state
}

fn resume(state: State, firing: FiringId, name: &str) -> State {
    let (state, out) = turn(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(
        out.commands,
        [Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    launch(state, firing, 2, name)
}

#[test]
fn malformed_second_piece_rolls_back_the_batch_and_retries_with_the_same_names() {
    let mut worker = producer("producer", Permission::Append);
    worker.retry.attempts = 2;
    worker.retry.on_failure = false;
    worker.retry.classes.push("invalid_splice".to_owned());
    let (state, [id]) = begin(roots(vec![worker]));
    let state = launch(state, id, 1, "producer");
    let before = state.live().counters();
    let valid = || chain(Node::new("audit"), Node::new("verify"));
    let mut malformed = piece("invalid");
    malformed.nodes[0].scope = ScopeId::new(1);
    let state = retry(
        state,
        id,
        splice(Permission::Append, vec![valid(), malformed]),
    );
    assert_eq!(state.live().counters(), before);
    assert_eq!(state.live().graph().nodes.len(), 1);
    assert!(state.completions().next().is_none());

    let state = resume(state, id, "producer");
    let (state, out) = complete(state, id, 2, splice(Permission::Append, vec![valid()]));
    assert_eq!(state.result(NodeId::new(0)).unwrap().attempts, 2);
    let [audit] = admissions(&out);
    let (state, out) = succeed(launch(state, audit, 1, "audit"), audit);
    let [verify] = admissions(&out);
    let (state, _) = succeed(launch(state, verify, 1, "verify"), verify);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}

#[test]
fn ordered_pieces_gate_the_original_token_until_the_last_child_settles() {
    let graph = chain(
        producer("producer", Permission::Append),
        Node::new("downstream"),
    );
    let (state, [id]) = begin(graph);
    let state = launch(state, id, 1, "producer");
    let request = splice(Permission::Append, vec![piece("audit"), piece("verify")]);
    let (state, out) = complete(state, id, 1, request);
    let [audit, verify] = admissions(&out);
    let state = launch(state, audit, 1, "audit");
    let state = launch(state, verify, 1, "verify");
    let (state, out) = succeed(state, verify);
    let [] = admissions(&out);
    let (state, out) = succeed(state, audit);
    assert!(out.records.iter().any(|record| matches!(record,
        Record::Emitted { to, token } if *to == NodeId::new(1)
            && token.from == id && token.edge == EdgeId::new(0)
            && token.payload.as_str() == Some("producer output")
    )));
    let [downstream] = admissions(&out);
    let (state, _) = succeed(launch(state, downstream, 1, "downstream"), downstream);
    assert!(state.finished());
}

#[test]
fn local_scope_tree_is_rooted_under_the_producers_non_root_scope() {
    let mut graph = roots(vec![producer("producer", Permission::Append)]);
    graph.scopes.push(Scope {
        name: "host".into(),
        parent: Some(ScopeId::new(0)),
    });
    graph.nodes[0].scope = ScopeId::new(1);
    let (state, [id]) = begin(graph);
    let state = launch(state, id, 1, "producer");
    let mut child = piece("child");
    child.scopes.push(Scope {
        name: "inner".into(),
        parent: Some(ScopeId::new(0)),
    });
    child.nodes[0].scope = ScopeId::new(1);
    let (state, out) = complete(state, id, 1, splice(Permission::Append, vec![child]));
    let graph = state.live().graph();
    assert_eq!(graph.scopes[2].parent, Some(ScopeId::new(1)));
    assert_eq!(graph.scopes[3].parent, Some(ScopeId::new(2)));
    assert_eq!(graph.nodes[1].scope, ScopeId::new(3));
    let [child] = admissions(&out);
    let (state, _) = succeed(launch(state, child, 1, "child"), child);
    assert!(state.finished());
}

fn cleanup(name: &str) -> Node {
    let mut node = Node::new(name);
    node.run_on_cancel = true;
    node
}

#[test]
fn cancellation_rejects_a_non_cleanup_descendant_even_with_cleanup_entries() {
    let (state, id) = running(Permission::Append);
    let (state, _) = turn(state, Event::Cancel(Target::Root));
    let mixed = chain(cleanup("cleanup"), Node::new("ordinary"));
    let state = rejected(state, id, splice(Permission::Append, vec![mixed]));
    assert_eq!(state.status(), RunStatus::Cancelled);
}

#[test]
fn cancellation_allows_an_entire_cleanup_chain_to_run() {
    let (state, id) = running(Permission::Append);
    let (state, _) = turn(state, Event::Cancel(Target::Root));
    let all_cleanup = chain(cleanup("flush"), cleanup("close"));
    let (state, out) = complete(state, id, 1, splice(Permission::Append, vec![all_cleanup]));
    let [flush] = admissions(&out);
    let (state, out) = succeed(launch(state, flush, 1, "flush"), flush);
    let [close] = admissions(&out);
    let (state, _) = succeed(launch(state, close, 1, "close"), close);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
}

#[test]
fn late_success_from_a_killed_child_cannot_add_work() {
    let (state, id) = running(Permission::Append);
    let child = roots(vec![producer("child", Permission::Append)]);
    let (state, out) = complete(state, id, 1, splice(Permission::Append, vec![child]));
    let [child] = admissions(&out);
    let state = launch(state, child, 1, "child");
    let before = state.live().counters();
    let (state, out) = turn(state, Event::Kill(Target::Root));
    assert!(out.commands.contains(&Command::Control {
        firing: child,
        control: Control::Kill,
    }));
    let (state, out) = turn(
        state,
        Event::Finished {
            firing: child,
            attempt: 1,
            outcome: splice(Permission::Append, vec![piece("late")]),
        },
    );
    let [] = admissions(&out);
    assert_eq!(state.live().counters(), before);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
}

#[test]
fn restart_discards_unseeded_cleanup_before_applying_the_edge() {
    let mut graph = chain(producer("plan", Permission::Append), Node::new("next"));
    graph.edges[0].restart = true;
    let (state, [plan]) = begin(graph);
    let mut cleanup = piece("cleanup");
    cleanup.nodes[0].run_on_cancel = true;
    let state = launch(state, plan, 1, "plan");
    let (state, out) = complete(state, plan, 1, splice(Permission::Append, vec![cleanup]));
    assert!(state.finished());
    assert!(out.commands.iter().any(|c| matches!(c, Command::Finish {
        restart: Some(node), .. } if *node == NodeId::new(1))));
    assert!(
        !out.commands
            .iter()
            .any(|c| matches!(c, Command::Admit { .. } | Command::Start { .. }))
    );
    assert!(
        !out.records
            .iter()
            .any(|r| matches!(r, Record::Emitted { .. }))
    );
}

#[test]
fn pending_replacement_preserves_a_partially_satisfied_finish() {
    let mut graph = chain(
        producer("plan", Permission::ReplacePending),
        Node::new("finish"),
    );
    graph.finish = Some(NodeId::new(1));
    let mut peer = Node::new("peer");
    peer.groups = vec![Group::first(vec![EdgeId::new(1)])];
    graph.nodes.push(peer);
    graph
        .edges
        .push(Edge::new(EdgeId::new(1), NodeId::new(2), NodeId::new(1)));
    graph.entries.push(NodeId::new(2));
    let (state, [plan, peer]) = begin(graph);
    let (state, out) = succeed(launch(state, peer, 1, "peer"), peer);
    let [] = admissions(&out);
    let (state, out) = complete(
        launch(state, plan, 1, "plan"),
        plan,
        1,
        splice(Permission::ReplacePending, vec![piece("review")]),
    );
    let [review] = admissions(&out);
    let (state, out) = succeed(launch(state, review, 1, "review"), review);
    let [finish] = admissions(&out);
    let (state, _) = succeed(launch(state, finish, 1, "finish"), finish);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}

#[test]
fn replacement_preserves_unreached_workflow_continuation_and_retires_a_killed_admission() {
    let mut graph = chain(
        producer("plan", Permission::ReplacePending),
        Node::new("finish"),
    );
    graph.finish = Some(NodeId::new(1));
    let (state, [plan]) = begin(graph);
    let mut child = piece("review");
    child.nodes[0].cancel_group = Some("audit".into());
    let state = launch(state, plan, 1, "plan");
    let (state, out) = complete(
        state,
        plan,
        1,
        splice(Permission::ReplacePending, vec![child]),
    );
    let [_review] = admissions(&out);
    let (state, out) = turn(state, Event::Kill(Target::Group("audit".into())));
    let [finish] = admissions(&out);
    let (state, _) = succeed(launch(state, finish, 1, "finish"), finish);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.result(NodeId::new(2)).is_none());
}

#[test]
fn replace_pending_retires_only_unstarted_work_in_the_same_run() {
    let (state, [owner, replacer]) = begin(roots(vec![
        producer("owner", Permission::Append),
        producer("replacer", Permission::ReplacePending),
    ]));
    let state = launch(state, owner, 1, "owner");
    let state = launch(state, replacer, 1, "replacer");
    let mut waiting = piece("waiting");
    waiting.nodes[0].retry.attempts = 2;
    let children = vec![
        piece("history"),
        piece("running"),
        waiting,
        piece("pending"),
    ];
    let (state, out) = complete(state, owner, 1, splice(Permission::Append, children));
    let [history, active, waiting, _pending] = admissions(&out);
    let (state, _) = succeed(launch(state, history, 1, "history"), history);
    let state = launch(state, active, 1, "running");
    let state = launch(state, waiting, 1, "waiting");
    let state = retry(state, waiting, Outcome::new(Status::Failure, json!(null)));

    let replacement = splice(Permission::ReplacePending, vec![piece("new")]);
    let (state, out) = complete(state, replacer, 1, replacement);
    assert!(!state.live().active(NodeId::new(5)));
    assert_eq!(
        state.result(NodeId::new(2)).unwrap().output.as_str(),
        Some("done")
    );
    assert!(state.live().active(NodeId::new(3)));
    assert!(state.live().active(NodeId::new(4)));
    let [new] = admissions(&out);
    let (state, _) = succeed(launch(state, new, 1, "new"), new);
    let (state, _) = succeed(state, active);
    let state = resume(state, waiting, "waiting");
    let (state, _) = complete(
        state,
        waiting,
        2,
        Outcome::new(Status::Success, json!("retried")),
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.result(NodeId::new(5)).is_none());
    assert_eq!(
        state.result(NodeId::new(3)).unwrap().status,
        Status::Success
    );
    assert_eq!(state.result(NodeId::new(4)).unwrap().attempts, 2);
}

#[test]
fn replace_own_refiring_withdraws_its_previous_child_but_not_a_siblings() {
    let mut owner = producer("owner", Permission::ReplaceOwn);
    owner.join = Join::Any;
    owner.max_firings = 2;
    let mut graph = roots(vec![
        owner,
        producer("sibling", Permission::Append),
        Node::new("driver"),
    ]);
    let mut trigger = Node::new("trigger");
    trigger.join = Join::Any;
    let mut forward = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(3));
    forward.when = Some("generation == 0".into());
    let drive = Edge::new(EdgeId::new(1), NodeId::new(2), NodeId::new(3));
    let mut back = Edge::new(EdgeId::new(2), NodeId::new(3), NodeId::new(0));
    back.back = true;
    graph.nodes[0].groups.push(Group::first(vec![forward.id]));
    graph.nodes[2].groups.push(Group::first(vec![drive.id]));
    trigger.groups.push(Group::first(vec![back.id]));
    graph.nodes.push(trigger);
    graph.edges = vec![forward, drive, back];
    let (state, [first, sibling, driver]) = begin(graph);
    let state = launch(state, first, 1, "owner");
    let (state, out) = complete(
        state,
        first,
        1,
        splice(Permission::Append, vec![piece("old")]),
    );
    let [_old] = admissions(&out);
    let state = launch(state, sibling, 1, "sibling");
    let (state, out) = complete(
        state,
        sibling,
        1,
        splice(Permission::Append, vec![piece("other")]),
    );
    let [other] = admissions(&out);
    let (state, out) = succeed(launch(state, driver, 1, "driver"), driver);
    let [trigger] = admissions(&out);
    let (state, out) = succeed(launch(state, trigger, 1, "trigger"), trigger);
    let [second] = admissions(&out);
    let state = launch(state, second, 1, "owner");
    let replacement = splice(Permission::ReplaceOwn, vec![piece("new")]);
    let (state, out) = complete(state, second, 1, replacement);
    assert!(!state.live().active(NodeId::new(4)));
    assert!(state.live().active(NodeId::new(5)));
    let [new] = admissions(&out);
    let (state, _) = succeed(launch(state, new, 1, "new"), new);
    let (state, _) = succeed(launch(state, other, 1, "other"), other);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}
