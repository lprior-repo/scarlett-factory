//! Port of `isTerminalWorkItem` (boards/semantics.js:257-265) and the `isTerminal` predicate that
//! `migrateOpenLegacyCards` receives (factory.js:656-673). The open pass copies every legacy card
//! this rejects; terminal cards wait for the full backfill.

use std::collections::BTreeMap;

use super::factory_intake_order_compare::PhaseKind;

/// Installed boards of one project: board id → phase kinds.
pub(super) type Boards = BTreeMap<String, BTreeMap<String, PhaseKind>>;

/// `boardForWorkItem` (semantics.js:12-14): a card without a board sits on the work board.
const WORK_BOARD: &str = "work";

/// `isTerminalWorkItem` (semantics.js:257-265). Only a single-stage card has a terminal stage.
/// An installed board answers from its own phase kinds; an uninstalled board falls back to the
/// seeded work or review board, whose `done` and `canceled` phases are terminal.
pub(super) fn is_terminal_work_item(
    boards: &Boards,
    board: Option<&str>,
    stages: &[String],
) -> bool {
    let board = board.unwrap_or(WORK_BOARD);
    let [stage] = stages else { return false };
    if let Some(kind) = boards.get(board).and_then(|phases| phases.get(stage)) {
        return *kind == PhaseKind::Terminal;
    }
    !boards.contains_key(board) && seeded_terminal(board, stage)
}

/// The `isTerminal` closure of factory.js:656-673. An unknown project, a registry that failed to
/// load, or a board the project does not install is not terminal, so the open pass copies it.
pub(super) fn open_pass_terminal(
    project: Option<&Boards>,
    board: Option<&str>,
    stages: &[String],
) -> bool {
    let Some(boards) = project else { return false };
    let id = board.unwrap_or(WORK_BOARD);
    boards.contains_key(id) && is_terminal_work_item(boards, board, stages)
}

/// Seeded `done` and `canceled` phases of the default work board (work.js) and the retired
/// review board (review.js), the only boards `isTerminalWorkItem` falls back to.
fn seeded_terminal(board: &str, stage: &str) -> bool {
    matches!((board, stage), ("work" | "review", "done" | "canceled"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(board: &str, phases: &[(&str, PhaseKind)]) -> Boards {
        BTreeMap::from([(
            board.to_owned(),
            phases
                .iter()
                .map(|(key, kind)| ((*key).to_owned(), *kind))
                .collect(),
        )])
    }

    fn stages(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    #[test]
    fn terminal_phase_of_installed_board_is_terminal() {
        let boards = installed("work", &[("shipped", PhaseKind::Terminal)]);
        assert!(is_terminal_work_item(&boards, None, &stages(&["shipped"])));
    }

    #[test]
    fn working_phase_of_installed_board_is_not_terminal() {
        let boards = installed(
            "work",
            &[("code", PhaseKind::Working), ("done", PhaseKind::Terminal)],
        );
        assert!(!is_terminal_work_item(&boards, None, &stages(&["code"])));
    }

    #[test]
    fn phase_missing_from_installed_board_is_not_terminal() {
        let boards = installed("work", &[("done", PhaseKind::Terminal)]);
        assert!(!is_terminal_work_item(
            &boards,
            None,
            &stages(&["retired-done"])
        ));
    }

    #[test]
    fn uninstalled_work_board_uses_seeded_terminal_phase() {
        let boards = Boards::new();
        assert!(is_terminal_work_item(&boards, None, &stages(&["done"])));
        assert!(!is_terminal_work_item(&boards, None, &stages(&["code"])));
    }

    #[test]
    fn uninstalled_custom_board_is_never_seeded_terminal() {
        let boards = Boards::new();
        assert!(!is_terminal_work_item(
            &boards,
            Some("custom"),
            &stages(&["done"])
        ));
    }

    #[test]
    fn multi_stage_card_is_not_terminal() {
        let boards = Boards::new();
        assert!(!is_terminal_work_item(
            &boards,
            None,
            &stages(&["done", "canceled"])
        ));
    }

    #[test]
    fn card_of_unknown_project_is_copied_by_open_pass() {
        assert!(!open_pass_terminal(None, None, &stages(&["done"])));
    }

    #[test]
    fn card_on_board_the_project_does_not_install_is_copied_by_open_pass() {
        let boards = installed("work", &[("done", PhaseKind::Terminal)]);
        assert!(!open_pass_terminal(
            Some(&boards),
            Some("custom"),
            &stages(&["done"])
        ));
    }

    #[test]
    fn terminal_card_on_installed_board_is_left_for_full_backfill() {
        let boards = installed("work", &[("done", PhaseKind::Terminal)]);
        assert!(open_pass_terminal(Some(&boards), None, &stages(&["done"])));
    }

    #[test]
    fn seeded_work_board_kinds_decide_terminal_cards() {
        use super::super::factory_boards::WORK_CODE_PHASES;
        use super::super::factory_intake_registry::phase_kind;
        let phases: BTreeMap<String, PhaseKind> = WORK_CODE_PHASES
            .iter()
            .filter_map(|phase| phase_kind(phase.kind).map(|kind| (phase.key.to_owned(), kind)))
            .collect();
        assert_eq!(phases.len(), WORK_CODE_PHASES.len());
        let boards = BTreeMap::from([(WORK_BOARD.to_owned(), phases)]);
        for phase in WORK_CODE_PHASES {
            assert_eq!(
                is_terminal_work_item(&boards, None, &stages(&[phase.key])),
                phase.kind == "terminal",
                "phase {}",
                phase.key
            );
        }
    }
}
