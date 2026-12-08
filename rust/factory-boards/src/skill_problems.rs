//! `findBoardSkillProblems` of `dist/skills/app-skills.js`: problems with the skills a board's
//! phases name in `runner.skill`. A skill is found when it is a code skill, bundled with Factory,
//! or one of the project's own. The original also looks for `<skill>/SKILL.md` in the app's local
//! `factory-skills` folder; that lookup reads the working directory and is not ported.

use std::collections::HashSet;

use crate::board::Board;
use crate::phase::PhaseKind;

/// `FACTORY_SKILL_NAMES` of `dist/workspace.js`.
const FACTORY_SKILL_NAMES: [&str; 9] = [
    "configure-factory-rules",
    "factory-build",
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-plan",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
    "factory-triage",
];

/// `REVIEW_ONLY_FACTORY_SKILLS` of `dist/workspace.js`.
const REVIEW_ONLY_FACTORY_SKILLS: [&str; 5] = [
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
];

/// The skill problems of one board's working phases, in phase order.
pub fn find_board_skill_problems(
    board: &Board,
    code_skills: &[String],
    project_skills: &HashSet<String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for phase in board.phases() {
        let Some(runner) = phase
            .runner
            .as_ref()
            .filter(|_| phase.kind == PhaseKind::Working)
        else {
            continue;
        };
        let Some(skill) = runner.skill.as_deref().filter(|skill| !skill.is_empty()) else {
            continue;
        };
        let place = format!("Board '{}' phase '{}'", board.id(), phase.key);
        let found = code_skills.iter().any(|name| name == skill)
            || FACTORY_SKILL_NAMES.contains(&skill)
            || project_skills.contains(skill);
        if !found {
            problems.push(format!(
                "{place} runs skill '{skill}', but no such skill exists. Pass it in MastraFactory({{ skills }}), add factory-skills/{skill}/SKILL.md, or create it in Settings › Skills."
            ));
        } else if REVIEW_ONLY_FACTORY_SKILLS.contains(&skill) && runner.context != "review" {
            problems.push(format!(
                "{place} runs review skill '{skill}' in the '{}' context; review skills only load in the 'review' context.",
                runner.context
            ));
        }
    }
    problems
}
