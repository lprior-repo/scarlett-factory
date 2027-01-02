use super::*;

#[test]
fn skill_request_preserves_the_selected_workspace_and_skill_path() {
    assert_eq!(skill_url("team one", "review", Some(".agents/skills/review")),
        "/api/workspaces/team%20one/skills/review?path=%2Eagents%2Fskills%2Freview");
    assert_eq!(skill_url("team", "review", None), "/api/workspaces/team/skills/review");
}

#[test]
fn skill_response_contains_actual_instructions_and_references() {
    let skill: Skill = serde_json::from_value(serde_json::json!({
        "name":"review", "description":"Review changes", "instructions":"Check the evidence", "references":["guide.md"]
    })).unwrap();
    assert_eq!(skill.instructions, "Check the evidence");
    assert_eq!(skill.references, ["guide.md"]);
}
