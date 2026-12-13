use std::collections::BTreeMap;

use super::factory_intake_order_compare::PhaseKind;

pub(super) type Boards = BTreeMap<String, BTreeMap<String, PhaseKind>>;

const WORK_BOARD: &str = "work";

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

pub(super) fn open_pass_terminal(
    project: Option<&Boards>,
    board: Option<&str>,
    stages: &[String],
) -> bool {
    let Some(boards) = project else { return false };
    let id = board.unwrap_or(WORK_BOARD);
    boards.contains_key(id) && is_terminal_work_item(boards, board, stages)
}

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
}
