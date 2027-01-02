#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use assert_cmd::Command;
use scarlett_core::flow::*;
use scarlett_runtime::flow::*;

const S: i64 = 1000;
const T0: i64 = 1_797_120_000_000;

fn bin() -> Command {
    let mut c = Command::cargo_bin("scarlett-flow").unwrap();
    c.env_remove("DATABASE_URL");
    c
}

#[test]
fn judge_workers_require_operator_owned_tools_and_exact_base_before_connecting() {
    let base = "a".repeat(40);
    for extra in [
        vec!["--judge", "/bin/titania-check"],
        vec!["--judge-base", &base],
        vec!["--judge-tools", "/offline"],
        vec!["--judge", "/bin/titania-check", "--judge-base", &base],
        vec![
            "--judge",
            "/bin/titania-check",
            "--judge-tools",
            "/offline",
            "--judge-base",
            "main",
        ],
    ] {
        let output = bin()
            .args([
                "worker",
                "--machine",
                "m",
                "--owner",
                "w",
                "--root",
                "/tmp/workspaces",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("DATABASE_URL"));
    }
}

fn stay(stage: &str, entered_s: i64, exited_s: Option<i64>) -> Stay {
    Stay {
        stage: stage.to_owned(),
        entered_ms: T0 + entered_s * S,
        exited_ms: exited_s.map(|s| T0 + s * S),
    }
}

fn fixed() -> FlowReport {
    let card = |id: &str, kind: Option<&str>, history| Card {
        id: id.to_owned(),
        board: "work".to_owned(),
        kind: kind.map(str::to_owned),
        history,
    };
    let cards = vec![
        card(
            "a",
            Some("feature"),
            vec![
                stay("intake", 0, Some(100)),
                stay("triage", 100, Some(160)),
                stay("planning", 160, Some(400)),
                stay("execute", 400, Some(1000)),
                stay("intake", 1000, Some(1300)),
                stay("execute", 1300, Some(1500)),
                stay("pr-review", 1500, Some(1900)),
                stay("done", 1900, None),
            ],
        ),
        card("b", None, vec![stay("intake", 50, None)]),
        card(
            "c",
            Some("bug"),
            vec![stay("intake", 0, Some(10)), stay("execute", 10, None)],
        ),
    ];
    let runs = [
        Run {
            card_id: "a".to_owned(),
            started_ms: T0 + 400 * S,
            end: RunEnd::At {
                ended_ms: T0 + 850 * S,
                outcome: RunOutcome::Complete,
            },
        },
        Run {
            card_id: "c".to_owned(),
            started_ms: T0 + 10 * S,
            end: RunEnd::Open,
        },
    ];
    compute_flow(
        &[work_board()],
        &cards,
        &runs,
        Window {
            since_ms: T0 - 3600 * S,
            until_ms: T0 + 2000 * S,
        },
    )
}

#[test]
fn spec_103_text_report_matches_the_layout() {
    let text = render(&fixed(), &[], false);
    for line in [
        "Flow report  2026-12-12T23:00:00Z .. 2026-12-13T00:33:20Z",
        "board work",
        "completed    1  (feature 1)",
        "flow time    p50 30m 0s  p85 30m 0s  (n=1)",
        "runs         2 started: 1 complete, 0 error, 0 interrupted, 0 unknown, 1 running",
        "run success  100.0% (1 of 1 finished)",
        "efficiency   25.0% of flow time in runs  (n=1)",
        "constraint   execute (most time in flow)",
        "phase       kind      load  dwell       in flow",
        "intake      resting      1  39m 20s     5m 0s",
        "execute     working      1  46m 30s     46m 30s",
        "done        terminal     0  0s          0s",
        "station cycle triage: median 1m 0s (n=1)",
        "station cycle planning: median 4m 0s (n=1)",
        "station cycle execute: median 3m 20s (n=1)",
    ] {
        assert!(
            text.lines().any(|l| l.trim_end() == line),
            "missing line {line:?} in:\n{text}"
        );
    }
    assert!(!text.contains("malformed"));
}

#[test]
fn spec_106_empty_report_prints_na_and_lists_malformed() {
    let t = T0;
    let empty = compute_flow(
        &[work_board()],
        &[],
        &[],
        Window {
            since_ms: t,
            until_ms: t,
        },
    );
    let text = render(&empty, &["x1".to_owned(), "x2".to_owned()], false);
    assert!(
        text.contains("flow time    p50 n/a  p85 n/a  (n=0)"),
        "{text}"
    );
    assert!(
        text.contains("efficiency   n/a") && text.contains("constraint   n/a"),
        "{text}"
    );
    assert!(text.contains("malformed cards (2): x1, x2"), "{text}");
    let v: serde_json::Value =
        serde_json::from_str(&render(&empty, &["x1".to_owned()], true)).unwrap();
    assert_eq!(v["report"]["boards"][0]["completed"], 0);
    assert!(v["report"]["boards"][0]["efficiency"].is_null());
    assert_eq!(v["malformed"][0], "x1");
}

#[test]
fn spec_108_database_down_exits_3_without_the_password() {
    let out = bin()
        .args([
            "report",
            "--org",
            "o",
            "--project",
            "p",
            "--database-url",
            "postgres://factory:sekrit@127.0.0.1:1/factory",
        ])
        .assert()
        .code(3);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(
        stderr.contains("database unreachable at 127.0.0.1:1/factory"),
        "{stderr}"
    );
    assert!(!stderr.contains("sekrit"));
}

#[test]
fn spec_108_missing_arguments_are_usage_errors() {
    bin()
        .args(["report", "--org", "o", "--project", "p"])
        .assert()
        .code(2);
    bin()
        .args(["report", "--database-url", "postgres://u@h/d"])
        .assert()
        .code(2);
}

#[test]
fn spec_103_long_stays_print_hours_and_unknown_stays_are_listed() {
    let cards = vec![Card {
        id: "a".to_owned(),
        board: "work".to_owned(),
        kind: None,
        history: vec![stay("execute", 0, None), stay("review", 0, None)],
    }];
    let report = compute_flow(
        &[work_board()],
        &cards,
        &[],
        Window {
            since_ms: T0,
            until_ms: T0 + 11_100 * S,
        },
    );
    let text = render(&report, &[], false);
    assert!(
        text.lines()
            .any(|l| l.trim_end() == "execute     working      1  3h 5m       3h 5m"),
        "{text}"
    );
    assert!(text.contains("stays in unknown phases: 1"), "{text}");
}

#[test]
fn spec_108_ambiguous_url_exits_2_without_the_password() {
    let out = bin()
        .args([
            "report",
            "--org",
            "o",
            "--project",
            "p",
            "--database-url",
            "postgres://factory:/sekrit@localhost:5432/factory",
        ])
        .assert()
        .code(2);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(stderr.contains("database url is not valid"), "{stderr}");
    assert!(!stderr.contains("sekrit"));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_108_report_end_to_end(pool: sqlx::PgPool) {
    for sql in [
        include_str!("fixtures/schema.sql"),
        include_str!("../../src/events/schema.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    }
    let now = chrono::Utc::now();
    let at = |mins: i64| {
        (now - chrono::Duration::minutes(mins)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    sqlx::query(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, triage_type, stages, stage_history, \
         sessions, created_by, created_at, updated_at) VALUES (gen_random_uuid(), 'org', 'p1', 'w', 'feature', '[]', $1, '{}', 't', now(), now())",
    )
    .bind(serde_json::json!([
        { "stage": "intake", "enteredAt": at(30), "exitedAt": at(20) },
        { "stage": "execute", "enteredAt": at(20), "exitedAt": at(5) },
        { "stage": "done", "enteredAt": at(5) }
    ]))
    .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, outcome) \
         SELECT 'r:' || k.kind, k.kind, $1::timestamptz - make_interval(mins => k.mins), 'org', 'p1', b.id::text, 'r', k.outcome \
         FROM factory_board_items b, (VALUES ('run_start', 15, NULL), ('run_end', 10, 'complete')) AS k(kind, mins, outcome)",
    )
    .bind(now)
    .execute(&pool).await.unwrap();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(pool.connect_options().get_database().unwrap());
    let out = tokio::task::spawn_blocking(move || {
        bin()
            .args([
                "report",
                "--org",
                "org",
                "--project",
                "p1",
                "--hours",
                "1",
                "--json",
                "--database-url",
                url.as_str(),
            ])
            .assert()
            .success()
    })
    .await
    .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let board = &v["report"]["boards"][0];
    assert_eq!(board["completed"], 1);
    assert_eq!(board["completed_by_kind"]["feature"], 1);
    assert_eq!(board["flow_time_p50_ms"], 900_000);
    assert_eq!(board["constraint"], "execute");
    assert_eq!(board["efficiency_count"], 1);
    assert!((board["efficiency"].as_f64().unwrap() - 1.0 / 3.0).abs() < 1e-5);
    assert_eq!(v["report"]["runs"]["complete"], 1);
    assert_eq!(v["report"]["runs"]["success_rate"], 1.0);
}
