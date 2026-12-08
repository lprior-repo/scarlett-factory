//! The route checks, busy check, approval gate, policy, and rule decision of a transition
//! (`#evaluateAndCommit` before its commit). A refusal is the code and reason the commit records.

use serde_json::{Map, Value, json};

use super::actor::TransitionActor;
use super::board::{PhaseKind, TransitionBoard};
use super::consent::{accepts_work, stage_transition_message};
use super::decision::{DecisionKind, RunDecision, run_already_underway, starts_run};
use super::evaluation::Decision;
use super::phase_run::{PhaseEntry, phase_run_decision};
use super::policy::{PolicyContext, PolicyVerdict, RuleFailure, TransitionPolicy, reason_failure};
use super::pr_rejection::pull_request_card_rejection;
use super::request::TransitionRequest;
use super::service::{InstalledBoard, TransitionCall, item_card_shape};
use super::store::WorkItem;

/// The longest causal chain a transition may carry before it is refused.
const MAX_CAUSAL_CHAIN: usize = 8;
/// The refusal when a card-moving request meets a card whose run is busy (`BUSY_CARD_MOVE_REFUSAL`).
pub(super) const BUSY_CARD_MOVE_REFUSAL: &str = "Another run can't start while this card is busy.";

/// A code and reason a transition is refused with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refusal {
    pub code: String,
    pub reason: String,
}

/// Builds a refusal from a code and reason.
pub(super) fn refuse(code: &str, reason: impl Into<String>) -> Refusal {
    Refusal {
        code: code.to_owned(),
        reason: reason.into(),
    }
}

/// The boards and phases a transition moves between.
pub(super) struct Route<'b> {
    pub from_board: &'b TransitionBoard,
    pub board: &'b TransitionBoard,
    pub policy: Option<&'b dyn TransitionPolicy>,
    pub from_stage: String,
    pub crosses: bool,
}

/// A transition the rules accept: its decisions and what its move means for consent.
pub(super) struct Accepted {
    pub decisions: Vec<Decision>,
    pub accepted_intent: bool,
    pub works: bool,
    pub human_move: bool,
}

/// Looks up an installed board by id.
pub(super) fn find_board<'b>(boards: &'b [InstalledBoard], id: &str) -> Option<&'b InstalledBoard> {
    boards.iter().find(|installed| installed.board.id == id)
}

/// Whether a person (not an agent, system, or forge user) made the request (`actor.type === "human"`).
fn is_person(request: &TransitionRequest) -> bool {
    matches!(request.actor, TransitionActor::Human { .. })
}

/// Checks the request against the card and both boards, and resolves the target board.
pub(super) fn route<'b>(
    boards: &'b [InstalledBoard],
    call: &TransitionCall,
    item: &WorkItem,
) -> Result<Route<'b>, Refusal> {
    let request = &call.request;
    if call.causal_chain.len() > MAX_CAUSAL_CHAIN {
        return Err(refuse(
            "causal_depth_exceeded",
            "Factory rule causal depth exceeded.",
        ));
    }
    check_card_board(boards, item, request)?;
    let from_board = &find_board(boards, &request.board)
        .ok_or_else(|| {
            refuse(
                "invalid_transition",
                format!("Board \"{}\" is not installed.", request.board),
            )
        })?
        .board;
    if request.to_board.is_some() && !request.event_route && !request.is_human_transition() {
        return Err(refuse(
            "invalid_transition",
            "Only a card-move rule or a person can move a card to another board.",
        ));
    }
    let target = request.to_board.as_deref().unwrap_or(&request.board);
    let crosses = target != request.board;
    let installed = find_board(boards, target).ok_or_else(|| {
        refuse(
            "invalid_transition",
            format!("Board \"{target}\" is not installed."),
        )
    })?;
    let board = &installed.board;
    let from_stage = canonical_stage(from_board, item)?;
    if let Some(reason) = pull_request_card_rejection(board, item_card_shape(item), &request.stage)
    {
        return Err(refuse("invalid_transition", reason));
    }
    let files_past_edges = call.route_filing && from_stage == from_board.initial_phase;
    check_transition(board, request, &from_stage, crosses, files_past_edges)?;
    if crosses && !request.event_route {
        check_crossing(from_board, board, &from_stage, &request.stage)?;
    }
    Ok(Route {
        from_board,
        board,
        policy: installed.policy.as_deref(),
        from_stage,
        crosses,
    })
}

/// Checks that the card's board is the request's board, or that a legacy card falls back to `work`.
fn check_card_board(
    boards: &[InstalledBoard],
    item: &WorkItem,
    request: &TransitionRequest,
) -> Result<(), Refusal> {
    if item.board.is_none() && find_board(boards, "work").is_none() {
        return Err(refuse(
            "invalid_transition",
            "This legacy work item has no assigned board. Assign an installed board and phase through the work-item PATCH endpoint before transitioning it.",
        ));
    }
    let item_board = item.board_id();
    if request.board != item_board {
        return Err(refuse(
            "invalid_transition",
            format!(
                "The work item belongs to board \"{item_board}\", not \"{}\".",
                request.board
            ),
        ));
    }
    Ok(())
}

/// The card's one phase, which must be a phase of its board.
fn canonical_stage(from_board: &TransitionBoard, item: &WorkItem) -> Result<String, Refusal> {
    match item.stages.as_slice() {
        [only] if from_board.has_phase(only) => Ok(only.clone()),
        _ => Err(refuse(
            "invalid_transition",
            "The work item does not have one canonical phase on the requested board.",
        )),
    }
}

/// Whether the target phase exists and the declared transitions allow the move.
fn check_transition(
    board: &TransitionBoard,
    request: &TransitionRequest,
    from: &str,
    crosses: bool,
    files_past_edges: bool,
) -> Result<(), Refusal> {
    let stage = request.stage.as_str();
    let allowed =
        request.event_route || crosses || files_past_edges || board.allows_transition(from, stage);
    if board.has_phase(stage) && allowed {
        return Ok(());
    }
    if crosses {
        return Err(refuse(
            "invalid_transition",
            format!("The {} board has no phase {stage}.", board.name),
        ));
    }
    let mut next: Vec<&str> = Vec::new();
    for phase in board.next_phases(from) {
        if !next.contains(&phase.as_str()) {
            next.push(phase.as_str());
        }
    }
    let next_reason = if next.is_empty() {
        format!("No next stage is declared from {from}.")
    } else {
        format!("Next stages declared from {from}: {}.", next.join(", "))
    };
    Err(refuse(
        "invalid_transition",
        format!(
            "The {} board does not allow moving from {from} to {stage}. {next_reason}",
            board.name
        ),
    ))
}

/// A move across boards may not leave a finished card or land on a finished phase.
fn check_crossing(
    from_board: &TransitionBoard,
    board: &TransitionBoard,
    from: &str,
    stage: &str,
) -> Result<(), Refusal> {
    if from_board.is_terminal(from) {
        return Err(refuse(
            "invalid_transition",
            format!(
                "The work item is finished on the {} board and stays there.",
                from_board.name
            ),
        ));
    }
    if board.is_terminal(stage) {
        return Err(refuse(
            "invalid_transition",
            format!(
                "A card finishes on its own board; move it to a non-terminal {} phase instead.",
                board.name
            ),
        ));
    }
    Ok(())
}

/// Whether a phase may start a run when the card moves into it (`phaseMayStartRun`).
fn may_start_run(board: &TransitionBoard, stage: &str) -> bool {
    board
        .phase(stage)
        .is_some_and(|phase| !matches!(phase.kind, PhaseKind::Resting | PhaseKind::Terminal))
}

/// Whether a person's move needs the busy check: it crosses boards, or it moves the card into
/// a phase that may start a run (`#evaluateAndCommit`'s `card_busy` condition).
pub(super) fn busy_check_applies(call: &TransitionCall, route: &Route<'_>) -> bool {
    let request = &call.request;
    if !request.is_human_transition() || request.initial_entry {
        return false;
    }
    if route.crosses {
        return true;
    }
    if call.run_interrupted {
        return false;
    }
    request.cause.as_deref() != Some("run_start")
        && (route.from_stage != request.stage || request.reenter)
        && may_start_run(route.board, &request.stage)
}

/// The card metadata key recording the last phase an exit tool finished (`PHASE_EXIT_METADATA_KEY`).
const PHASE_EXIT_METADATA_KEY: &str = "phaseExit";

/// Whether the exit tool of `stage` succeeded since the card last entered it (`exitToolSucceeded`).
/// Timestamps are the store's fixed-width UTC ISO strings, so they compare as text.
pub(super) fn exit_tool_succeeded(item: &WorkItem, stage: &str, tool: &str) -> bool {
    let Some(exit) = item.metadata.get(PHASE_EXIT_METADATA_KEY) else {
        return false;
    };
    let field = |key: &str| exit.get(key).and_then(Value::as_str);
    let (Some(phase), Some(exited_tool), Some(at)) = (field("phase"), field("tool"), field("at"))
    else {
        return false;
    };
    if phase != stage || exited_tool != tool {
        return false;
    }
    let entered = item.stage_history.as_array().and_then(|history| {
        history.iter().rev().find(|entry| {
            entry.get("stage").and_then(Value::as_str) == Some(stage)
                && entry.get("exitedAt").is_none()
        })
    });
    entered
        .and_then(|entry| entry.get("enteredAt").and_then(Value::as_str))
        .is_some_and(|entered_at| at >= entered_at)
}

/// Refuses a move that would leave the card's exit tool unfinished (`approval_required`).
fn check_approval(
    call: &TransitionCall,
    route: &Route<'_>,
    item: &WorkItem,
) -> Result<(), Refusal> {
    let request = &call.request;
    let stage = request.stage.as_str();
    let from_phase = match route.from_board.phase(&route.from_stage) {
        Some(phase) if matches!(phase.kind, PhaseKind::Working) => phase,
        _ => return Ok(()),
    };
    let Some(exit_tool) = from_phase.exit_tool.as_deref() else {
        return Ok(());
    };
    let gated = !is_person(request)
        && request.cause.as_deref() != Some("run_start")
        && !request.event_route
        && route.from_stage != stage
        && route.board.is_working(stage);
    if !gated {
        return Ok(());
    }
    let satisfied = (exit_tool == "submit_plan"
        && (call.plan_approved || call.completed_tool.as_deref() == Some("submit_plan")))
        || (exit_tool != "submit_plan" && call.completed_tool.as_deref() == Some(exit_tool))
        || exit_tool_succeeded(item, &route.from_stage, exit_tool)
        || (call.plans_auto_approved && exit_tool == "submit_plan");
    if satisfied {
        return Ok(());
    }
    let phase_name = from_phase.name.as_str();
    let target = route.board.phase(stage).map_or(stage, |p| p.name.as_str());
    let reason = if exit_tool == "submit_plan" {
        format!(
            "{phase_name} ends when submit_plan comes back with an approved plan; until then the card stays here. Call submit_plan and wait for a person to approve the plan (or for it to be approved automatically); its approval is the outcome that moves the card into {target}."
        )
    } else {
        format!(
            "{phase_name} ends when {exit_tool} succeeds; until then the card stays here. A person can also move it from the Factory board or a chat they are signed in to."
        )
    };
    Err(refuse("approval_required", reason))
}

/// Runs the board's policy on the move, mapping its verdict and failures to a refusal.
fn check_policy(call: &TransitionCall, route: &Route<'_>, item: &WorkItem) -> Result<(), Refusal> {
    let Some(policy) = route.policy else {
        return Ok(());
    };
    let request = &call.request;
    let context = PolicyContext {
        item,
        board: route.board.id.as_str(),
        from_stage: Some(route.from_stage.as_str()),
        to_stage: request.stage.as_str(),
        initial_entry: request.initial_entry,
        reenter: request.reenter,
        is_human_transition: request.is_human_transition(),
        plan_approved: call.plan_approved,
        plans_auto_approved: call.plans_auto_approved,
    };
    match policy.evaluate(&context) {
        Ok(PolicyVerdict::Allow) => Ok(()),
        Ok(PolicyVerdict::Reject { code, reason }) => match reason_failure(&reason) {
            Some(message) => Err(refuse(
                "rule_error",
                format!("Factory rule failed: {message}"),
            )),
            None => Err(Refusal { code, reason }),
        },
        Err(RuleFailure::Timeout) => Err(refuse("timeout", "Factory rule evaluation timed out.")),
        Err(RuleFailure::Error(message)) => Err(refuse(
            "rule_error",
            format!("Factory rule failed: {message}"),
        )),
    }
}

/// The run the entry into the target phase starts, minus one the card's run already covers.
fn run_decisions(call: &TransitionCall, item: &WorkItem, route: &Route<'_>) -> Vec<Decision> {
    let request = &call.request;
    let entry = PhaseEntry {
        initial_entry: request.initial_entry,
        reenter: request.reenter,
        board_entry: route.crosses,
    };
    let mut decisions = phase_run_decision(
        route.board,
        &request.stage,
        item,
        &request.ingress.identity,
        Some(route.from_stage.as_str()),
        entry,
    )
    .into_iter()
    .filter(|decision| !(starts_run(&decision.run) && run_already_underway(request, &decision.run)))
    .collect::<Vec<Decision>>();
    if call.untrusted_pull_request_event {
        for decision in &mut decisions {
            mark_untrusted(decision);
        }
    }
    decisions
}

/// A skill run or a prepared binding message from an untrusted pull request event is marked as such.
fn mark_untrusted(decision: &mut Decision) {
    let kind = decision.body.get("type").and_then(Value::as_str);
    let prepared = decision.body.get("prepareBinding") == Some(&json!(true));
    if kind == Some("invokeSkill") || (kind == Some("sendMessage") && prepared) {
        decision
            .body
            .insert("untrustedPullRequestEvent".to_owned(), json!(true));
    }
}

/// A `sendMessage` decision that announces the stage move ahead of the run (`factory-stage:`).
fn stage_message_decision(
    transition_id: &str,
    message: String,
    entering: bool,
    seat: Option<&str>,
) -> Decision {
    let prepare = entering && seat.is_some();
    let mut body = Map::new();
    body.insert("type".to_owned(), json!("sendMessage"));
    body.insert(
        "idempotencyKey".to_owned(),
        json!(format!("factory-stage:{transition_id}")),
    );
    body.insert("message".to_owned(), json!(message));
    body.insert("priority".to_owned(), json!("urgent"));
    body.insert("idleBehavior".to_owned(), json!("wake"));
    if let (true, Some(role)) = (entering, seat) {
        body.insert("role".to_owned(), json!(role));
        body.insert("prepareBinding".to_owned(), json!(true));
    }
    Decision {
        run: RunDecision {
            kind: DecisionKind::SendMessage {
                prepare_binding: prepare,
            },
            role: if prepare {
                seat.map(str::to_owned)
            } else {
                None
            },
        },
        body,
    }
}

/// Adds the stage-move message: onto the skill when one runs, else as its own decision.
fn add_stage_message(
    decisions: &mut Vec<Decision>,
    transition_id: &str,
    route: &Route<'_>,
    stage: &str,
    entering: bool,
) {
    let crossing = route
        .crosses
        .then_some((route.from_board.name.as_str(), route.board.name.as_str()));
    let message = stage_transition_message(&route.from_stage, stage, crossing);
    if let Some(skill) = decisions
        .iter_mut()
        .find(|decision| matches!(decision.run.kind, DecisionKind::InvokeSkill { .. }))
    {
        skill.set_preceding_message(&message);
        return;
    }
    let seat = route.board.role_for_phase(stage);
    decisions.insert(
        0,
        stage_message_decision(transition_id, message, entering, seat),
    );
}

/// Decides a transition the route admits: the approval gate, the policy, then its run decisions.
pub(super) fn decide(
    call: &TransitionCall,
    transition_id: &str,
    item: &WorkItem,
    route: &Route<'_>,
) -> Result<Accepted, Refusal> {
    let request = &call.request;
    let stage = request.stage.as_str();
    check_approval(call, route, item)?;
    check_policy(call, route, item)?;
    let mut decisions = run_decisions(call, item, route);
    let entering = route.board.is_working(stage);
    let human_move = is_person(request)
        && (route.from_stage != stage || route.crosses)
        && request.cause.as_deref() != Some("run_start");
    if human_move {
        add_stage_message(&mut decisions, transition_id, route, stage, entering);
    }
    let accepted_intent = request.is_human_transition()
        && accepts_work(route.board, route.from_board, &route.from_stage, stage);
    Ok(Accepted {
        decisions,
        accepted_intent,
        works: entering,
        human_move,
    })
}
