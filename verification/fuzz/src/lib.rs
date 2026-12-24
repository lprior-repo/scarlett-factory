use scarlett_core::board_engine::transition_policy::{
    InvalidPolicyResult, TRIAGE_TYPES, TransitionPolicyResult, parse_policy_result,
};
use scarlett_core::contracts::factory_board_run::{
    APPLIED_MOVES, Actor, CardRunState, InvokeSkill, MoveInput, RunState, WorkKind, after_move,
};
use scarlett_core::decisions::js_date::{MAX_TIME_CLIP, parse_js_date, to_iso_string};
use serde_json::Value;

mod fleet_planner;
pub mod parsers;
const MAX_INPUT: usize = 4096;
const REJECT_CODES: [&str; 9] = [
    "forbidden",
    "invalid_transition",
    "missing_binding",
    "stale",
    "timeout",
    "rule_error",
    "causal_depth_exceeded",
    "repeated_transition",
    "approval_required",
];

pub use fleet_planner::FleetPlannerCoverage;
pub fn fuzz_fleet_planner(data: &[u8]) {
    fleet_planner::fuzz_fleet_planner(data);
}

pub fn check_fleet_planner_concurrency(seed: u64) -> FleetPlannerCoverage {
    fleet_planner::check_fleet_planner_concurrency(seed)
}
pub fn check_fleet_planner_seed(data: &[u8]) -> FleetPlannerCoverage {
    fleet_planner::check_fleet_planner_seed(data)
}

pub fn fuzz_js_date(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if let Some(milliseconds) = parse_js_date(input, Some) {
        assert!(milliseconds.abs() <= MAX_TIME_CLIP);
        let canonical = to_iso_string(milliseconds);
        assert_eq!(parse_js_date(&canonical, |_| None), Some(milliseconds));
    }
}

pub fn check_js_date_seed(data: &[u8]) {
    let input = std::str::from_utf8(data).expect("date seed is UTF-8");
    let expected = match input {
        "2023-02-29T12:34:56Z" => "2023-03-01T12:34:56.000Z",
        "2024-02-29T12:34:56.789Z" => "2024-02-29T12:34:56.789Z",
        "+275760-09-13T00:00:00.000Z" => "+275760-09-13T00:00:00.000Z",
        _ => panic!("missing semantic expectation for JS date seed"),
    };
    let actual = parse_js_date(input, Some).map(|milliseconds| to_iso_string(milliseconds));
    assert_eq!(actual.as_deref(), Some(expected));
}

pub fn fuzz_transition_policy(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(input) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    if let Ok(Some(result)) = parse_policy_result(Some(&input)) {
        match &result {
            TransitionPolicyResult::Allow {
                triage_type,
                accept,
            } => {
                assert!(
                    triage_type
                        .as_deref()
                        .is_none_or(|name| TRIAGE_TYPES.contains(&name))
                );
                assert!(accept.is_none_or(|value| value));
            }
            TransitionPolicyResult::Reject { code, reason } => {
                assert!(REJECT_CODES.contains(&code.as_str()));
                assert!(!reason.is_empty());
                assert!(reason.chars().count() <= 512);
                assert_eq!(reason.trim_matches(js_whitespace), reason);
            }
        }
        let encoded = serde_json::to_value(&result).expect("policy result serializes");
        let reparsed = parse_policy_result(Some(&encoded)).expect("canonical result parses");
        assert_eq!(reparsed, Some(result));
    }
}

pub fn check_transition_policy_seed(data: &[u8]) {
    let input = serde_json::from_slice::<Value>(data).expect("policy seed is JSON");
    let expected: Result<Option<TransitionPolicyResult>, InvalidPolicyResult> = if input
        == serde_json::json!({"type":"allow","triageType":"bug","accept":true})
    {
        Ok(Some(TransitionPolicyResult::Allow {
            triage_type: Some("bug".to_owned()),
            accept: Some(true),
        }))
    } else if input == serde_json::json!({"type":"reject","code":"stale","reason":[]}) {
        Err(InvalidPolicyResult)
    } else if input
        == serde_json::json!({"type":"reject","code":"stale","reason":"\u{2003}reload transition\u{2003}"})
    {
        Ok(Some(TransitionPolicyResult::Reject {
            code: "stale".to_owned(),
            reason: "reload transition".to_owned(),
        }))
    } else if input == serde_json::json!({"type":"allow","accept":true,"ignored":1}) {
        Err(InvalidPolicyResult)
    } else {
        panic!("missing semantic expectation for transition policy seed")
    };
    assert_eq!(parse_policy_result(Some(&input)), expected);
}

fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

struct RunStateCase {
    previous: RunState,
    phase: &'static str,
    board: &'static str,
    kind: WorkKind,
    actor: Actor,
    transition_id: String,
    accepted: bool,
    invoke_skill: InvokeSkill,
    autonomy_armed: bool,
    starts_in_auto_phase: bool,
}

impl RunStateCase {
    fn input(&self) -> MoveInput<'_> {
        MoveInput {
            phase: self.phase,
            board: self.board,
            kind: self.kind,
            actor: self.actor,
            transition_id: &self.transition_id,
            accepted: self.accepted,
            invoke_skill: self.invoke_skill,
            autonomy_armed: self.autonomy_armed,
            starts_in_auto_phase: self.starts_in_auto_phase,
        }
    }
}

fn run_state_case(data: &[u8]) -> Option<RunStateCase> {
    if data.len() > MAX_INPUT {
        return None;
    }
    let byte = |index: usize| data.get(index).copied().unwrap_or_default();
    let actor = match byte(0) % 3 {
        0 => Actor::Human,
        1 => Actor::Agent,
        _ => Actor::Other,
    };
    let kind = match byte(1) % 3 {
        0 => WorkKind::Working,
        1 => WorkKind::Resting,
        _ => WorkKind::Terminal,
    };
    let invoke_skill = if byte(2) & 1 == 0 {
        InvokeSkill::No
    } else {
        InvokeSkill::Yes {
            untrusted_pull_request_event: byte(2) & 2 != 0,
        }
    };
    let accepted = byte(3) & 1 != 0;
    let autonomy_armed = byte(4) & 1 != 0;
    let starts_in_auto_phase = byte(5) & 1 != 0;
    let phase = if byte(6) & 1 == 0 { "work" } else { "review" };
    let board = if byte(7) & 1 == 0 { "main" } else { "aux" };
    let transition_id = format!("transition-{}", byte(8));
    let previous = previous_state(data, &transition_id);
    Some(RunStateCase {
        previous,
        phase,
        board,
        kind,
        actor,
        transition_id,
        accepted,
        invoke_skill,
        autonomy_armed,
        starts_in_auto_phase,
    })
}

fn assert_move_effects(previous: &RunState, next: &RunState, input: &MoveInput<'_>) {
    let duplicate = input.accepted
        && previous.state.is_some()
        && previous
            .applied_moves
            .as_deref()
            .is_some_and(|ids| ids.iter().any(|id| id == input.transition_id));
    let same_visit_without_invoke = previous.state.is_some()
        && previous.phase.as_deref() == Some(input.phase)
        && previous.board.as_deref() == Some(input.board)
        && (!input.accepted || input.invoke_skill == InvokeSkill::No);
    if duplicate || same_visit_without_invoke {
        assert_eq!(next, previous);
        return;
    }

    assert_eq!(next.phase.as_deref(), Some(input.phase));
    assert_eq!(next.board.as_deref(), Some(input.board));
    assert_eq!(next.probes, Some(0));
    assert_eq!(next.reason, None);
    assert_eq!(
        next.last_outcome,
        previous
            .last_outcome
            .as_ref()
            .filter(|outcome| !outcome.is_empty())
            .cloned()
    );
    assert_eq!(next.counted_run_ends, previous.counted_run_ends);

    let invoke = if input.accepted {
        input.invoke_skill
    } else {
        InvokeSkill::No
    };
    let expected_state = match input.kind {
        WorkKind::Resting => CardRunState::Resting,
        WorkKind::Terminal => CardRunState::Terminal,
        WorkKind::Working => match invoke {
            InvokeSkill::Yes {
                untrusted_pull_request_event: false,
            } if input.actor != Actor::Other
                || input.autonomy_armed
                || input.starts_in_auto_phase =>
            {
                CardRunState::Running
            }
            _ => CardRunState::AwaitingStart,
        },
    };
    assert_eq!(next.state, Some(expected_state));

    let prior_moves = previous.applied_moves.as_deref().unwrap_or_default();
    if input.accepted {
        let moves = next
            .applied_moves
            .as_deref()
            .expect("accepted move is recorded");
        let retained = prior_moves.len().min(APPLIED_MOVES - 1);
        assert_eq!(moves.len(), retained + 1);
        assert!(moves.len() <= APPLIED_MOVES);
        assert_eq!(moves.last().map(String::as_str), Some(input.transition_id));
        assert_eq!(
            &moves[..retained],
            &prior_moves[prior_moves.len() - retained..]
        );
    } else {
        assert_eq!(next.applied_moves, previous.applied_moves);
    }
}

pub fn fuzz_run_state_transition(data: &[u8]) {
    let Some(case) = run_state_case(data) else {
        return;
    };
    let previous = &case.previous;
    let input = case.input();
    let next = after_move(previous, input.clone());
    assert_move_effects(previous, &next, &input);

    let repeated = after_move(&next, input.clone());
    assert_move_effects(&next, &repeated, &input);

    let intervening = MoveInput {
        phase: if case.phase == "work" {
            "review"
        } else {
            "work"
        },
        board: if case.board == "main" { "aux" } else { "main" },
        kind: WorkKind::Resting,
        actor: Actor::Human,
        transition_id: "intervening-transition",
        accepted: true,
        invoke_skill: InvokeSkill::No,
        autonomy_armed: false,
        starts_in_auto_phase: false,
    };
    let delayed = after_move(&next, intervening.clone());
    assert_move_effects(&next, &delayed, &intervening);
    let replayed = after_move(&delayed, input.clone());
    assert_move_effects(&delayed, &replayed, &input);
    if case.accepted
        && delayed.state.is_some()
        && delayed
            .applied_moves
            .as_deref()
            .is_some_and(|ids| ids.iter().any(|id| id == &case.transition_id))
    {
        assert_eq!(replayed, delayed);
    }

    let encoded = serde_json::to_vec(&next).expect("run state serializes");
    let decoded: RunState = serde_json::from_slice(&encoded).expect("run state deserializes");
    assert_eq!(decoded, next);
}

pub fn check_run_state_seed(data: &[u8]) {
    let expected = match data {
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] => RunState {
            state: Some(CardRunState::AwaitingStart),
            phase: Some("work".to_owned()),
            board: Some("main".to_owned()),
            probes: Some(0),
            ..RunState::default()
        },
        [2, 0, 1, 1, 0, 0, 0, 0, 7, 1, 2, 0, 0, 0] => RunState {
            state: Some(CardRunState::AwaitingStart),
            phase: Some("work".to_owned()),
            board: Some("main".to_owned()),
            probes: Some(0),
            last_outcome: Some("completed".to_owned()),
            reason: None,
            counted_run_ends: Some(vec!["old-run".to_owned()]),
            applied_moves: Some(vec![
                "prior-transition".to_owned(),
                "transition-7".to_owned(),
            ]),
        },
        [2, 2, 3, 1, 0, 0, 1, 1, 3, 1, 6, 0, 0, 0] => RunState {
            state: Some(CardRunState::Terminal),
            phase: Some("review".to_owned()),
            board: Some("aux".to_owned()),
            probes: Some(0),
            last_outcome: Some("completed".to_owned()),
            reason: None,
            counted_run_ends: Some(vec!["old-run".to_owned()]),
            applied_moves: Some(vec![
                "prior-transition".to_owned(),
                "transition-3".to_owned(),
            ]),
        },
        [3, 3, 1, 1, 0, 0, 1, 1, 8, 1, 2, 0, 0, 0, 0, 1] => RunState {
            state: Some(CardRunState::Running),
            phase: Some("review".to_owned()),
            board: Some("aux".to_owned()),
            probes: Some(0),
            last_outcome: Some("completed".to_owned()),
            reason: None,
            counted_run_ends: Some(vec!["old-run".to_owned()]),
            applied_moves: Some(vec![
                "old-1".to_owned(),
                "old-2".to_owned(),
                "old-3".to_owned(),
                "old-4".to_owned(),
                "old-5".to_owned(),
                "old-6".to_owned(),
                "old-7".to_owned(),
                "transition-8".to_owned(),
            ]),
        },
        _ => panic!("missing semantic expectation for run-state seed"),
    };
    let case = run_state_case(data).expect("run-state seed exceeds input bound");
    assert_eq!(after_move(&case.previous, case.input()), expected);
}

fn previous_state(data: &[u8], transition_id: &str) -> RunState {
    if data.get(9).copied().unwrap_or_default() & 1 == 0 {
        return RunState::default();
    }
    let state = match data.get(10).copied().unwrap_or_default() % 7 {
        0 => CardRunState::Resting,
        1 => CardRunState::AwaitingStart,
        2 => CardRunState::Running,
        3 => CardRunState::Probing,
        4 => CardRunState::AwaitingApproval,
        5 => CardRunState::NeedsAttention,
        _ => CardRunState::Terminal,
    };
    let phase = (data.get(11).copied().unwrap_or_default() & 1 == 0).then(|| "work".to_owned());
    let board = (data.get(12).copied().unwrap_or_default() & 1 == 0).then(|| "main".to_owned());
    let applied_moves = if data.get(15).copied().unwrap_or_default() & 1 != 0 {
        (0..8).map(|index| format!("old-{index}")).collect()
    } else if data.get(14).copied().unwrap_or_default() & 1 == 0 {
        vec!["prior-transition".to_owned()]
    } else {
        vec![transition_id.to_owned()]
    };
    RunState {
        state: Some(state),
        phase,
        board,
        probes: Some(u32::from(data.get(13).copied().unwrap_or_default())),
        last_outcome: Some("completed".to_owned()),
        reason: Some("prior".to_owned()),
        counted_run_ends: Some(vec!["old-run".to_owned()]),
        applied_moves: Some(applied_moves),
    }
}
