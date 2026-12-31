use scarlett_flow::{
    Event,
    engine::{Admission, Choice},
    ids::EdgeId,
};
use scarlett_runtime::flow::owner::{
    self, AdmitRequest, Owner, Policy, PolicyView, Reply, RouteRequest, StandardPolicy,
};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "owner-review";

struct Manual;

impl Policy for Manual {
    fn admit(&self, view: &PolicyView, request: &AdmitRequest) -> Reply {
        if request.firing.is_none() {
            return Reply::Later;
        }
        StandardPolicy::default().admit(view, request)
    }

    fn route(&self, _: &PolicyView, _: &RouteRequest) -> Reply {
        Reply::Later
    }
}

async fn decide(pool: &PgPool, run: Uuid, request: &str, event: &Event) -> Result<(), sqlx::Error> {
    assert!(!owner::decide(pool, "other", run, 0, request, event).await?);
    assert!(!owner::decide(pool, PROJECT, run, 1, request, event).await?);
    assert!(owner::decide(pool, PROJECT, run, 0, request, event).await?);
    assert!(!owner::decide(pool, PROJECT, run, 0, "duplicate", event).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn inspected_decisions_drive_manual_admission_and_routes()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = r#"nodes:
  choose:
    step: noop
    tiers:
      - rule: first
        arms: [{to: filtered, when: false}]
      - rule: lowest_rank
        arms:
          - {to: selected, rank: 5, weight: 3}
          - {to: choose, restart: true, rank: 2, weight: 7}
  filtered: {step: noop}
  selected:
    step: noop
    config: {detail: private-config}
    parallel:
      - {to: ignored, when: false}
      - done
  ignored: {step: noop}
  done: {step: noop}
"#;
    let run = owner::start_yaml(
        pool,
        PROJECT,
        "review",
        source,
        json!({"input":"private-input"}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(pool.to_owned(), "review".into(), "machine".into(), Manual);
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    assert!(matches!(
        owner::inspect(pool, "other", run).await,
        Err(sqlx::Error::RowNotFound)
    ));
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["execution"], 0);
    assert_eq!(
        report["active"],
        json!([{"phase":"admission", "node":null, "firing":null, "attempt":0}])
    );
    let root = &report["active"][0];
    let admission = Event::Admitted {
        firing: Deserialize::deserialize(&root["firing"])?,
        attempt: Deserialize::deserialize(&root["attempt"])?,
        decision: Admission::Admit,
    };
    decide(pool, run, "admit", &admission).await?;

    let routes = [
        (
            "choose",
            json!([{"group":0, "tier":1, "rule":"lowest_rank", "candidates":[
                {"edge":2, "target":"choose", "rank":2, "weight":7, "restart":true},
                {"edge":1, "target":"selected", "rank":5, "weight":3, "restart":false}
            ]}]),
        ),
        (
            "selected",
            json!([
                {"group":0, "tier":null, "rule":"first", "candidates":[]},
                {"group":1, "tier":0, "rule":"first", "candidates":[
                    {"edge":4, "target":"done", "rank":null, "weight":0, "restart":false}
                ]}
            ]),
        ),
        ("done", json!([])),
    ];
    for (node, expected) in routes {
        driver.tick().await?;
        driver.tick().await?;
        let report = owner::inspect(pool, PROJECT, run).await?;
        let active = report["active"].as_array().ok_or("missing activity")?;
        assert_eq!(active.len(), 1, "{report}");
        let route = &active[0];
        assert_eq!(route["phase"], "routing");
        assert_eq!(route["node"], node);
        assert_eq!(route["attempt"], 1);
        assert_eq!(route["restart_allowed"], true);
        assert_eq!(route["groups"], expected);
        assert!(!route.to_string().contains("private-"));
        let mut choices = Vec::new();
        for group in route["groups"].as_array().ok_or("missing groups")? {
            let edge = group["candidates"]
                .as_array()
                .ok_or("missing candidates")?
                .iter()
                .find(|candidate| candidate["restart"] == false)
                .map(|candidate| EdgeId::deserialize(&candidate["edge"]))
                .transpose()?;
            choices.push(Choice {
                group: Deserialize::deserialize(&group["group"])?,
                edge,
                draw: None,
                reason: (node == "choose").then(|| "continue without restarting".into()),
                blocked: false,
            });
        }
        let answer = Event::Routed {
            firing: Deserialize::deserialize(&route["firing"])?,
            attempt: Deserialize::deserialize(&route["attempt"])?,
            choices,
        };
        decide(pool, run, node, &answer).await?;
    }
    driver.tick().await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["active"], json!([]));
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    assert_eq!(outcomes.len(), 3);
    for node in ["choose", "selected", "done"] {
        assert!(
            outcomes
                .iter()
                .any(|outcome| { outcome["node"] == node && outcome["status"] == "success" })
        );
    }
    Ok(())
}
