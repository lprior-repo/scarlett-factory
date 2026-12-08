//! Scheduling policy for the Factory decision dispatcher: lane classification, slot accounting per
//! claim cycle, poll cadence, and how a dispatch outcome settles. Ported from `rules/dispatcher.js`
//! (`#claimAndStart`, `#cycle`, `#dispatchDecision`) and `rules/run-bearing.js`.

use crate::factory_dispatch_errors::{FailureCode, is_terminal_failure};

pub const LEASE_MS: i64 = 30_000;
pub const POLL_MS: i64 = 1_000;
pub const IDLE_RECHECK_MS: i64 = 3_600_000;
pub const BATCH_SIZE: usize = 10;
/// `MAX_IN_FLIGHT` in `dist/rules/dispatcher.js` L44: the default run-slot cap.
pub const DEFAULT_MAX_IN_FLIGHT: usize = 10;
pub const MAX_INTERACTIVE_IN_FLIGHT: usize = 2;
pub const BOOKKEEPING_MAX_IN_FLIGHT: usize = 4;
pub const POSTPONE_MS: i64 = 10_000;

/// `options.maxInFlight` as `FactoryDecisionDispatcher` reads it (`dist/rules/dispatcher.js`
/// L480-481): an absent, non-finite, or non-positive value falls back to the default; otherwise
/// the value is floored. `Some(0.5)` floors to `0`, as in the original.
pub fn max_in_flight(requested: Option<f64>) -> usize {
    match requested {
        Some(value) if value.is_finite() && value > 0.0 => value.floor() as usize,
        _ => DEFAULT_MAX_IN_FLIGHT,
    }
}

/// `isRunBearingDecision`: decisions that start or wait on an agent run and so hold a run slot.
pub fn is_run_bearing(decision_type: &str) -> bool {
    matches!(
        decision_type,
        "invokeSkill" | "sendMessage" | "signalActivity"
    )
}

/// Who asked for a decision, as far as interactive classification needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionProvenance {
    /// `actor.type === "github"`.
    pub github_actor: bool,
    /// `actor.human === true`.
    pub human: bool,
    /// `actor.trusted === true`.
    pub trusted: bool,
    /// `actor.factoryAuthored` is not `false`: a missing or `true` value counts as factory-authored.
    pub factory_authored: bool,
    /// `causalChain.length === 0`.
    pub root_event: bool,
}

/// `isInteractiveDecision`: a person's reply that should not wait behind automated work.
pub fn is_interactive(
    decision_type: &str,
    idle_behavior: Option<&str>,
    provenance: &DecisionProvenance,
) -> bool {
    matches!(decision_type, "sendMessage" | "signalActivity")
        && idle_behavior != Some("persist")
        && provenance.root_event
        && provenance.github_actor
        && provenance.human
        && provenance.trusted
        && !provenance.factory_authored
}

/// The claim lane a deferred decision belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionLane {
    /// Run-bearing and a person's reply: the interactive reserve, then spare run slots.
    Interactive,
    /// Run-bearing and automated: the run slots.
    Automated,
    /// Everything else (transitions and status moves): the bookkeeping slots.
    Bookkeeping,
}

pub fn decision_lane(
    decision_type: &str,
    idle_behavior: Option<&str>,
    provenance: &DecisionProvenance,
) -> DecisionLane {
    if !is_run_bearing(decision_type) {
        DecisionLane::Bookkeeping
    } else if is_interactive(decision_type, idle_behavior, provenance) {
        DecisionLane::Interactive
    } else {
        DecisionLane::Automated
    }
}

/// Slots already held by this process, by lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotsInUse {
    pub run: usize,
    pub interactive: usize,
    pub bookkeeping: usize,
}

/// What one claim cycle may take. `None` means that lane is not claimed this cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimPlan {
    /// Pending kickoffs claimed into the run lane.
    pub pending_starts: Option<usize>,
    /// Interactive claims. The first `interactive_reserve` claimed go to the interactive lane,
    /// the rest into the run lane.
    pub interactive: Option<usize>,
    pub interactive_reserve: usize,
    pub automated: Option<usize>,
    pub bookkeeping: Option<usize>,
}

/// Computes the claim limits from the slots in use (`#claimAndStart` capacity arithmetic).
pub fn plan_claims(in_use: SlotsInUse, max_in_flight: usize) -> ClaimPlan {
    let run_free = max_in_flight.saturating_sub(in_use.run);
    let reserve = MAX_INTERACTIVE_IN_FLIGHT.saturating_sub(in_use.interactive);
    let bookkeeping_free = BOOKKEEPING_MAX_IN_FLIGHT.saturating_sub(in_use.bookkeeping);
    let limit = |capacity: usize| (capacity > 0).then(|| capacity.min(BATCH_SIZE));
    ClaimPlan {
        pending_starts: limit(run_free),
        interactive: limit(reserve + run_free),
        interactive_reserve: reserve,
        automated: limit(run_free),
        bookkeeping: limit(bookkeeping_free),
    }
}

/// Routes an interactive claim (by its index in the claimed batch) to the lane that holds it.
pub fn interactive_claim_lane(index: usize, plan: &ClaimPlan) -> DecisionLane {
    if index < plan.interactive_reserve {
        DecisionLane::Interactive
    } else {
        DecisionLane::Automated
    }
}

/// `full` in `#claimAndStart`: a claim returned its whole limit, so more work may be waiting.
pub fn batch_is_full(claimed: usize, limit: usize) -> bool {
    claimed >= limit
}

/// Delay until the next cycle, from `#cycle`. `busy` is true when a claim came back full or any
/// slot is in use; otherwise the next due time, bounded to `[POLL_MS, IDLE_RECHECK_MS]`.
pub fn next_cycle_delay_ms(now_ms: i64, busy: bool, due_at_ms: &[i64]) -> i64 {
    if busy {
        return POLL_MS;
    }
    let until_due = due_at_ms
        .iter()
        .min()
        .map_or(IDLE_RECHECK_MS, |due| due.saturating_sub(now_ms));
    until_due.clamp(POLL_MS, IDLE_RECHECK_MS)
}

/// How one dispatch attempt ended, before it is written back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchOutcome {
    Completed,
    /// The card moved on before the decision could act.
    Superseded,
    /// The decision could not act yet and did nothing.
    Postponed,
    /// A typed dispatch failure. `rule_rejected_settled` is a board rule rejection that already
    /// settled the decision, which is terminal regardless of code.
    Failed {
        code: FailureCode,
        rule_rejected_settled: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settlement {
    Completed,
    Superseded,
    Postponed,
    Failed { terminal: bool },
}

/// The settlement `#dispatchDecision` writes for an outcome after `attempts` claims.
pub fn settle(outcome: DispatchOutcome, attempts: i64) -> Settlement {
    match outcome {
        DispatchOutcome::Completed => Settlement::Completed,
        DispatchOutcome::Superseded => Settlement::Superseded,
        DispatchOutcome::Postponed => Settlement::Postponed,
        DispatchOutcome::Failed {
            code,
            rule_rejected_settled,
        } => Settlement::Failed {
            terminal: failure_is_terminal(code, rule_rejected_settled, attempts),
        },
    }
}

/// A failure settles for good when a board rule already rejected the decision, or when its code and
/// attempt count leave no retry.
pub fn failure_is_terminal(code: FailureCode, rule_rejected_settled: bool, attempts: i64) -> bool {
    rule_rejected_settled || is_terminal_failure(attempts, code)
}

/// Whether a failed attempt advances the decision's delivery generation (`!executionCompleted`).
pub fn advances_delivery_generation(settlement: Settlement, execution_completed: bool) -> bool {
    matches!(settlement, Settlement::Failed { .. }) && !execution_completed
}

/// The postpone time: the caller's `availableAt` when given, else `now + POSTPONE_MS`.
pub fn postpone_until_ms(now_ms: i64, requested_ms: Option<i64>) -> i64 {
    requested_ms.unwrap_or(now_ms.saturating_add(POSTPONE_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn human_reply() -> DecisionProvenance {
        DecisionProvenance {
            github_actor: true,
            human: true,
            trusted: true,
            factory_authored: false,
            root_event: true,
        }
    }

    #[test]
    fn only_person_replies_are_interactive() {
        assert_eq!(
            decision_lane("sendMessage", None, &human_reply()),
            DecisionLane::Interactive
        );
        let mut downstream = human_reply();
        downstream.root_event = false;
        assert_eq!(
            decision_lane("sendMessage", None, &downstream),
            DecisionLane::Automated
        );
        let mut bot = human_reply();
        bot.human = false;
        assert_eq!(
            decision_lane("signalActivity", None, &bot),
            DecisionLane::Automated
        );
        assert_eq!(
            decision_lane("sendMessage", Some("persist"), &human_reply()),
            DecisionLane::Automated
        );
        assert_eq!(
            decision_lane("transition", None, &human_reply()),
            DecisionLane::Bookkeeping
        );
    }

    #[test]
    fn claim_plan_reserves_interactive_slots_and_caps_batches() {
        let idle = plan_claims(SlotsInUse::default(), DEFAULT_MAX_IN_FLIGHT);
        assert_eq!(idle.pending_starts, Some(BATCH_SIZE));
        assert_eq!(idle.interactive, Some(BATCH_SIZE));
        assert_eq!(idle.interactive_reserve, 2);
        assert_eq!(idle.bookkeeping, Some(BOOKKEEPING_MAX_IN_FLIGHT));

        let full_run = plan_claims(
            SlotsInUse {
                run: DEFAULT_MAX_IN_FLIGHT,
                interactive: 0,
                bookkeeping: 0,
            },
            DEFAULT_MAX_IN_FLIGHT,
        );
        assert_eq!(full_run.pending_starts, None);
        assert_eq!(full_run.automated, None);
        assert_eq!(full_run.interactive, Some(2));

        let reserve_busy = plan_claims(
            SlotsInUse {
                run: 3,
                interactive: 2,
                bookkeeping: 4,
            },
            DEFAULT_MAX_IN_FLIGHT,
        );
        assert_eq!(reserve_busy.interactive_reserve, 0);
        assert_eq!(reserve_busy.interactive, Some(7));
        assert_eq!(reserve_busy.bookkeeping, None);
        assert_eq!(
            interactive_claim_lane(0, &reserve_busy),
            DecisionLane::Automated
        );
    }

    #[test]
    fn first_claims_fill_the_interactive_reserve() {
        let plan = plan_claims(
            SlotsInUse {
                run: 0,
                interactive: 1,
                bookkeeping: 0,
            },
            DEFAULT_MAX_IN_FLIGHT,
        );
        assert_eq!(plan.interactive_reserve, 1);
        assert_eq!(interactive_claim_lane(0, &plan), DecisionLane::Interactive);
        assert_eq!(interactive_claim_lane(1, &plan), DecisionLane::Automated);
    }

    #[test]
    fn configured_max_in_flight_caps_run_slots() {
        let plan = plan_claims(
            SlotsInUse {
                run: 6,
                interactive: 0,
                bookkeeping: 0,
            },
            8,
        );
        assert_eq!(plan.pending_starts, Some(2));
        assert_eq!(plan.automated, Some(2));
        assert_eq!(plan.interactive, Some(4));
    }

    #[test]
    fn max_in_flight_uses_default_for_absent_or_unusable_values() {
        assert_eq!(max_in_flight(None), DEFAULT_MAX_IN_FLIGHT);
        assert_eq!(max_in_flight(Some(f64::NAN)), DEFAULT_MAX_IN_FLIGHT);
        assert_eq!(max_in_flight(Some(f64::INFINITY)), DEFAULT_MAX_IN_FLIGHT);
        assert_eq!(max_in_flight(Some(0.0)), DEFAULT_MAX_IN_FLIGHT);
        assert_eq!(max_in_flight(Some(-3.0)), DEFAULT_MAX_IN_FLIGHT);
        assert_eq!(max_in_flight(Some(8.9)), 8);
        assert_eq!(max_in_flight(Some(0.5)), 0);
    }

    #[test]
    fn cycle_delay_is_poll_when_busy_else_next_due_clamped() {
        assert_eq!(next_cycle_delay_ms(0, true, &[999_999_999]), POLL_MS);
        assert_eq!(next_cycle_delay_ms(0, false, &[]), IDLE_RECHECK_MS);
        assert_eq!(next_cycle_delay_ms(1_000, false, &[1_200, 5_000]), POLL_MS);
        assert_eq!(next_cycle_delay_ms(0, false, &[9_000, 5_000]), 5_000);
        assert_eq!(
            next_cycle_delay_ms(0, false, &[10_000_000]),
            IDLE_RECHECK_MS
        );
    }

    #[test]
    fn failed_settlement_is_terminal_by_rule_or_attempts() {
        assert_eq!(
            settle(
                DispatchOutcome::Failed {
                    code: FailureCode::RunFailed,
                    rule_rejected_settled: false,
                },
                1
            ),
            Settlement::Failed { terminal: false }
        );
        assert_eq!(
            settle(
                DispatchOutcome::Failed {
                    code: FailureCode::RunIncomplete,
                    rule_rejected_settled: false,
                },
                2
            ),
            Settlement::Failed { terminal: true }
        );
        assert_eq!(
            settle(
                DispatchOutcome::Failed {
                    code: FailureCode::Unknown,
                    rule_rejected_settled: true,
                },
                1
            ),
            Settlement::Failed { terminal: true }
        );
        assert_eq!(settle(DispatchOutcome::Postponed, 9), Settlement::Postponed);
    }

    #[test]
    fn generation_advances_only_for_unfinished_failures() {
        let failed = Settlement::Failed { terminal: false };
        assert!(advances_delivery_generation(failed, false));
        assert!(!advances_delivery_generation(failed, true));
        assert!(!advances_delivery_generation(Settlement::Completed, false));
        assert_eq!(postpone_until_ms(5, None), 10_005);
        assert_eq!(postpone_until_ms(5, Some(42)), 42);
    }
}
