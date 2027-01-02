use serde_json::json;

use super::{Step, get, post};

pub fn steps() -> Vec<Step> {
    let phases = json!([
        {"key":"queued","name":"Queued","kind":"resting","nextPhases":["busy"]},
        {"key":"busy","name":"Busy","kind":"working","nextPhases":["done","queued"]},
        {"key":"done","name":"Done","kind":"terminal","nextPhases":["queued"]}
    ]);
    vec![
        post("POST /web/factory/projects", "/web/factory/projects", json!({"name":"Flow project"}))
            .local()
            .status(&[201])
            .save("p", "/project/id")
            .has("/project/name", json!("Flow project")),
        post(
            "PATCH /web/factory/projects/:id",
            "/web/factory/projects/{p}",
            json!({"name":"Flow project renamed","description":"edited"}),
        )
        .local()
        .read("/web/factory/projects/{p}", "/project/name", json!("Flow project renamed")),
        post(
            "POST /web/factory/projects/:id/boards",
            "/web/factory/projects/{p}/boards",
            json!({"key":"flow-board","name":"Flow board","phases":phases}),
        )
        .local()
        .status(&[201])
        .save("board_rev", "/board/revision"),
        post(
            "PATCH /web/factory/projects/:id/boards/:boardKey",
            "/web/factory/projects/{p}/boards/flow-board",
            json!({"name":"Flow board renamed","expectedRevision":"<board_rev>"}),
        )
        .local()
        .has("/board/name", json!("Flow board renamed"))
        .save("board_rev", "/board/revision")
        .read("/web/factory/projects/{p}/boards/flow-board", "/board/name", json!("Flow board renamed")),
        post(
            "POST /web/factory/projects/:id/work-items",
            "/web/factory/projects/{p}/work-items",
            json!({"board":"flow-board","title":"First card","description":"body"}),
        )
        .local()
        .save("card", "/workItem/id")
        .has("/workItem/title", json!("First card"))
        .read("/web/factory/projects/{p}/work-items/{card}", "/workItem/title", json!("First card")),
        post(
            "PATCH /web/factory/work-items/:id",
            "/web/factory/work-items/{card}",
            json!({"title":"Renamed card"}),
        )
        .local(),
        post(
            "POST /web/factory/projects/:id/work-items/:workItemId/transition",
            "/web/factory/projects/{p}/work-items/{card}/transition",
            json!({"board":"flow-board","stage":"busy","expectedRevision":"<board_rev>","requestId":"00000000-0000-4000-8000-000000000001","cause":"flow test"}),
        )
        .local(),
        post(
            "POST /web/factory/projects/:id/boards/:boardKey/reset",
            "/web/factory/projects/{p}/boards/flow-board/reset",
            json!({}),
        )
        .local()
        .status(&[409])
        .has("/error", json!("not_code_board")),
        post(
            "PUT /web/factory/projects/:id/sandbox-envs/:name",
            "/web/factory/projects/{p}/sandbox-envs/FLOW_VALUE",
            json!({"value":"one","appliesTo":"both"}),
        )
        .local(),
        post(
            "PATCH /web/factory/projects/:id/sandbox-envs/:name",
            "/web/factory/projects/{p}/sandbox-envs/FLOW_VALUE",
            json!({"appliesTo":"build"}),
        )
        .local(),
        post(
            "POST /web/factory/projects/:id/skills",
            "/web/factory/projects/{p}/skills",
            json!({"name":"flow-skill","content":"---\nname: flow-skill\ndescription: flow\n---\nDo the flow."}),
        )
        .local()
        .status(&[201]),
        post(
            "PUT /web/factory/projects/:id/skills/:name",
            "/web/factory/projects/{p}/skills/flow-skill",
            json!({"content":"---\nname: flow-skill\ndescription: flow\n---\nDo it again."}),
        )
        .local(),
        post(
            "POST /web/factory/projects/:id/attention/read-all",
            "/web/factory/projects/{p}/attention/read-all",
            json!({}),
        )
        .local(),
        get("/web/factory/projects/{p}/boards").local(),
    ]
}
