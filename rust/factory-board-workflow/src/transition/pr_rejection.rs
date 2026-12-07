//! Pull request card shape validation (`boards/semantics.js` `pullRequestCardRejection`):
//! whether a move to a phase is valid for a card's PR shape.

use super::board::{PhaseKind, TransitionBoard};
use super::flow::{BoardFlow, board_flow};

/// A card's pull request shape as the rules read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardShape {
    /// Whether the card is itself a pull request (`source === "pullRequest"`).
    pub standalone_pull_request: bool,
    /// Whether the card has an attached pull request (own or linked).
    pub has_pull_request: bool,
}

/// Why a card's move is invalid given its PR shape, or `None` when it is valid.
pub fn pull_request_card_rejection(
    board: &TransitionBoard,
    card: CardShape,
    to_stage: &str,
) -> Option<String> {
    let flow = board_flow(board);
    #[allow(dead_code)]
    let review = flow.pull_request_review.as_deref()?;
    let review_name = board
        .phase(review)
        .map(|p| p.name.as_str())
        .unwrap_or(review);

    if !card.has_pull_request && to_stage == review {
        return Some(format!(
            "{review_name} holds only cards with a pull request; this work item enters it once a pull request is attached to it."
        ));
    }
    if !card.standalone_pull_request || to_stage == review || !board.is_working(to_stage) {
        return None;
    }
    let exits = build_exit_names(board, &flow, review);
    Some(format!(
        "A pull request card is only reviewed on the {} board; it cannot enter {to_stage}. Move it to {}.",
        board.name,
        exits.join(", ")
    ))
}

fn build_exit_names(board: &TransitionBoard, flow: &BoardFlow, review: &str) -> Vec<String> {
    let mut names = Vec::new();
    names.push(
        board
            .phase(review)
            .map_or(review.to_owned(), |p| p.name.clone()),
    );
    for (_, phase) in board.phases.iter() {
        if matches!(phase.kind, PhaseKind::Terminal) {
            names.push(phase.name.clone());
        }
    }
    names
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::if_same_then_else)]
mod tests {
    use super::*;
    // Value unused

    fn test_board(_has_review: bool, working_phases: &[&str]) -> TransitionBoard {
        let mut phases = Vec::new();
        phases.push((
            "backlog".to_owned(),
            crate::transition::board::Phase {
                kind: crate::transition::board::PhaseKind::Resting,
                name: "Backlog".to_owned(),
                context: None,
                tools: vec![],
                exit_tool: None,
                exit_tool_auto_approve: false,
                exit_tool_auto_approve_when: None,
                skill: None,
                instructions: None,
                goal: None,
            },
        ));
        for p in working_phases {
            let mut phase = crate::transition::board::Phase {
                kind: crate::transition::board::PhaseKind::Working,
                name: p.to_string(),
                context: Some("agent".to_owned()),
                tools: vec![],
                exit_tool: None,
                exit_tool_auto_approve: false,
                exit_tool_auto_approve_when: None,
                skill: None,
                instructions: None,
                goal: None,
            };
            if *p == "review" {
                phase.tools = vec!["factory_review_source".to_owned()];
                phase.context = Some("review".to_owned());
            }
            phases.push((p.to_string(), phase));
        }
        TransitionBoard {
            id: "work".to_owned(),
            name: "Work Board".to_owned(),
            initial_phase: "backlog".to_owned(),
            phases,
            source_closed: None,
            transitions: Vec::new(),
        }
    }

    #[test]
    fn card_without_pr_cannot_enter_review() {
        let board = test_board(true, &["working", "review"]);
        let card = CardShape {
            standalone_pull_request: false,
            has_pull_request: false,
        };
        let rejection = pull_request_card_rejection(&board, card, "review");
        assert!(rejection.is_some());
        assert!(
            rejection
                .unwrap()
                .contains("holds only cards with a pull request")
        );
    }

    #[test]
    fn card_without_pr_can_enter_other_working_phase() {
        let board = test_board(true, &["working", "review"]);
        let card = CardShape {
            standalone_pull_request: false,
            has_pull_request: false,
        };
        let rejection = pull_request_card_rejection(&board, card, "working");
        assert!(rejection.is_none());
    }

    #[test]
    fn pr_card_can_enter_review() {
        let board = test_board(true, &["working", "review"]);
        let card = CardShape {
            standalone_pull_request: true,
            has_pull_request: true,
        };
        let rejection = pull_request_card_rejection(&board, card, "review");
        assert!(rejection.is_none());
    }

    #[test]
    fn pr_card_cannot_enter_non_review_working_phase() {
        let board = test_board(true, &["working", "review"]);
        let card = CardShape {
            standalone_pull_request: true,
            has_pull_request: true,
        };
        let rejection = pull_request_card_rejection(&board, card, "working");
        assert!(rejection.is_some());
        assert!(rejection.unwrap().contains("only reviewed on the"));
    }

    #[test]
    fn no_review_phase_allows_any_move() {
        let board = test_board(false, &["working"]);
        let card = CardShape {
            standalone_pull_request: false,
            has_pull_request: false,
        };
        let rejection = pull_request_card_rejection(&board, card, "working");
        assert!(rejection.is_none());
    }
}
