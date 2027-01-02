use serde_json::json;

use super::{Step, get, post};

const NO_DECISION: &str = "00000000-0000-4000-8000-0000000000d1";
const NO_CARD: &str = "00000000-0000-4000-8000-0000000000c1";

fn bare(op: &'static str, path: &str) -> Step {
    Step::new(op, path, None)
}

pub fn steps() -> Vec<Step> {
    let phases = json!([
        {"key":"queued","name":"Queued","kind":"resting","nextPhases":["busy"]},
        {"key":"busy","name":"Busy","kind":"working","nextPhases":["done","queued"]},
        {"key":"done","name":"Done","kind":"terminal","nextPhases":["queued"]}
    ]);
    vec![
        post("POST /web/factory/projects", "/web/factory/projects", json!({"name":"Webfactory flow project"}))
            .local()
            .status(&[201])
            .save("wf_p", "/project/id"),
        post(
            "POST /web/factory/projects/:id/boards",
            "/web/factory/projects/{wf_p}/boards",
            json!({"key":"wf-board","name":"Webfactory board","phases":phases}),
        )
        .local()
        .status(&[201]),
        bare(
            "POST /web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/read",
            "/web/factory/projects/{wf_p}/attention/automation-failed/00000000-0000-4000-8000-0000000000a1/1/read",
        )
        .local()
        .status(&[409])
        .has("/error", json!("attention_item_not_current")),
        bare(
            "POST /web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/archive",
            "/web/factory/projects/{wf_p}/attention/automation-failed/00000000-0000-4000-8000-0000000000a1/1/archive",
        )
        .local()
        .status(&[409])
        .has("/error", json!("attention_item_not_current")),
        bare(
            "POST /web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/restore",
            "/web/factory/projects/{wf_p}/attention/automation-failed/00000000-0000-4000-8000-0000000000a1/1/restore",
        )
        .local()
        .status(&[409])
        .has("/error", json!("attention_item_not_current")),
        bare(
            "POST /web/factory/projects/:id/decisions/:decisionId/approve",
            "/web/factory/projects/{wf_p}/decisions/00000000-0000-4000-8000-0000000000d1/approve",
        )
        .local()
        .status(&[409])
        .has("/error", json!("decision_not_proposed")),
        bare(
            "POST /web/factory/projects/:id/decisions/:decisionId/dismiss",
            "/web/factory/projects/{wf_p}/decisions/00000000-0000-4000-8000-0000000000d1/dismiss",
        )
        .local()
        .status(&[409])
        .has("/error", json!("decision_not_proposed")),
        bare(
            "POST /web/factory/projects/:id/decisions/:decisionId/retry",
            "/web/factory/projects/{wf_p}/decisions/00000000-0000-4000-8000-0000000000d1/retry",
        )
        .local()
        .status(&[409])
        .has("/error", json!("decision_not_retryable")),
        post(
            "PATCH /web/factory/projects/:id/environment",
            "/web/factory/projects/{wf_p}/environment",
            json!({"sandboxWorkingDirectory":"relative/path"}),
        )
        .local()
        .status(&[400])
        .has("/error", json!("invalid_environment")),
        Step::new(
            "PATCH /web/factory/projects/:id/environment",
            "/web/factory/projects/{wf_p}/environment",
            Some(json!({"sandboxWorkingDirectory":"/workspace/webfactory","workspaceSetupCommand":"make setup"})),
        )
        .local()
        .has("/environment/sandboxWorkingDirectory", json!("/workspace/webfactory"))
        .has("/environment/workspaceSetupCommand", json!("make setup"))
        .read(
            "/web/factory/projects/{wf_p}/environment",
            "/environment/sandboxWorkingDirectory",
            json!("/workspace/webfactory"),
        ),
        post(
            "POST /web/factory/projects/:id/environment/build",
            "/web/factory/projects/{wf_p}/environment/build",
            json!({"ignored":"local builds are disabled"}),
        )
        .local()
        .status(&[404])
        .has("/error", json!("no_builds")),
        post(
            "PUT /web/factory/projects/:id/intake-order",
            "/web/factory/projects/{wf_p}/intake-order",
            json!({"boardKeys":["wf-board"],"evaluator":"intake-order"}),
        )
        .local()
        .status(&[409])
        .has("/error", json!("intake_order_set_mismatch")),
        post(
            "POST /web/factory/projects/:id/intake-routes",
            "/web/factory/projects/{wf_p}/intake-routes",
            json!({"name":"Webfactory route","enabled":true,"target":{"boardKey":"wf-board","phaseKey":"queued"},"on":["work_item.opened"]}),
        )
        .local()
        .status(&[201])
        .has("/intakeRoute/target/boardKey", json!("wf-board"))
        .save("wf_route", "/intakeRoute/id")
        .save("wf_route_rev", "/intakeRoute/revision"),
        post(
            "POST /web/factory/projects/:id/intake-routes",
            "/web/factory/projects/{wf_p}/intake-routes",
            json!({"name":"Unknown destination","target":{"boardKey":"missing"},"on":["work_item.opened"]}),
        )
        .local()
        .status(&[422]),
        post(
            "PATCH /web/factory/projects/:id/intake-routes/:routeId",
            "/web/factory/projects/{wf_p}/intake-routes/{wf_route}",
            json!({"name":"Webfactory route renamed","expectedRevision":"<wf_route_rev>"}),
        )
        .local()
        .has("/intakeRoute/name", json!("Webfactory route renamed"))
        .save("wf_route_rev", "/intakeRoute/revision")
        .read(
            "/web/factory/projects/{wf_p}/intake-routes/{wf_route}",
            "/intakeRoute/name",
            json!("Webfactory route renamed"),
        ),
        post(
            "PATCH /web/factory/projects/:id/intake-routes/:routeId",
            "/web/factory/projects/{wf_p}/intake-routes/{wf_route}",
            json!({"name":"Stale rename","expectedRevision":1}),
        )
        .local()
        .status(&[409]),
        post(
            "POST /web/factory/projects/:id/intake-routes/reorder",
            "/web/factory/projects/{wf_p}/intake-routes/reorder",
            json!({"boardKey":"wf-board","ids":["<wf_route>"]}),
        )
        .local(),
        post(
            "POST /web/factory/projects/:id/intake-routes/reorder",
            "/web/factory/projects/{wf_p}/intake-routes/reorder",
            json!({"boardKey":"wf-board","ids":["<wf_route>","<wf_route>"]}),
        )
        .local()
        .status(&[422])
        .has("/error", json!("invalid_intake_route")),
        bare(
            "POST /web/factory/projects/:id/intake-routes/reroute",
            "/web/factory/projects/{wf_p}/intake-routes/reroute",
        )
        .local(),
        post(
            "POST /web/factory/projects/:id/intake/dry-run",
            "/web/factory/projects/{wf_p}/intake/dry-run",
            json!({"boards":[{"boardKey":"wf-board","routes":[{
                "name":"Draft route",
                "when":{"operator":"AND","conditions":[{"field":"item.title","operator":"equals","value":"Draft item"}]},
                "target":{"phaseKey":"queued"},
                "on":["work_item.opened"]
            }]}]}),
        )
        .local(),
        bare(
            "POST /web/factory/projects/:id/intake/not-routed/:decisionId/route-again",
            "/web/factory/projects/{wf_p}/intake/not-routed/00000000-0000-4000-8000-0000000000d1/route-again",
        )
        .local()
        .status(&[404])
        .has("/error", json!("intake_decision_not_found")),
        post(
            "POST /web/factory/projects/:id/intake/test",
            "/web/factory/projects/{wf_p}/intake/test",
            json!({"itemId":NO_DECISION}),
        )
        .local()
        .status(&[404])
        .has("/error", json!("intake_decision_not_found")),
        post(
            "PATCH /web/factory/projects/:id/repositories/:projectRepositoryId",
            "/web/factory/projects/{wf_p}/repositories/00000000-0000-4000-8000-0000000000f1",
            json!({"branch":"release/flow","setupCommand":"make flow","teardownCommand":null}),
        )
        .local()
        .status(&[404])
        .has("/error", json!("Project repository not found")),
        post(
            "POST /web/factory/projects/:id/runs/start",
            "/web/factory/projects/00000000-0000-4000-8000-0000000000aa/runs/start",
            json!({
                "sessionId":"00000000-0000-4000-8000-0000000000b1",
                "threadTitle":"Webfactory run",
                "kickoffKey":"webfactory-kickoff",
                "workItem":{"id":NO_CARD,"role":"work","input":{"title":"Run","metadata":{}}}
            }),
        )
        .local()
        .status(&[404])
        .has("/error", json!("Project not found")),
        post(
            "POST /web/factory/projects/:id/source-control-connections",
            "/web/factory/projects/{wf_p}/source-control-connections",
            json!({"integrationId":"github","installationId":"00000000-0000-4000-8000-0000000000c2"}),
        )
        .local()
        .status(&[404]),
        post(
            "POST /web/factory/projects/:id/source-control-connections/:connectionId/repositories",
            "/web/factory/projects/{wf_p}/source-control-connections/00000000-0000-4000-8000-0000000000e1/repositories",
            json!({"repositoryId":"9a100000-0000-4000-8000-000000000004","selectIntake":false}),
        )
        .local()
        .status(&[404])
        .has("/error", json!("Source-control connection not found")),
        post(
            "POST /web/factory/projects/:id/work-items/:workItemId/automation-runs",
            "/web/factory/projects/{wf_p}/work-items/00000000-0000-4000-8000-0000000000c1/automation-runs",
            json!({
                "requestId":"00000000-0000-4000-8000-0000000000d2",
                "expectedRevision":1,
                "role":"work",
                "skillName":"factory-plan",
                "arguments":"--fast"
            }),
        )
        .local()
        .status(&[404])
        .has("/error", json!("Work item not found")),
        post(
            "PUT /web/factory/projects/:id/work-items/:workItemId/working-pull-request",
            "/web/factory/projects/{wf_p}/work-items/00000000-0000-4000-8000-0000000000c1/working-pull-request",
            json!({"pullRequest":42,"expectedRevision":1}),
        )
        .local()
        .status(&[404]),
    ]
}
