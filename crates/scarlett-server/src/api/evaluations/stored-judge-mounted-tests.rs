use std::error::Error;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::{Extension, Json, Router};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::LOCAL_PROJECT_ID as PROJECT;
use super::{LOCAL_PROJECT_ID, OTHER_PROJECT_ID, fixture, score_body, send, send_for_project};
use crate::units::agent_generate::ProviderEndpointOverride;
use crate::units::stored_judge_runtime::StoredJudgeConfig;

const GENERATE: &str = "/api/agents/workflow-builder/generate";
const ANSWER: &str = "Final answer from the workflow listing.";
const PROMPT: &str = "List the available workflows.";
const INSTRUCTIONS: &str = "Judge the completed answer for faithfulness.";
const TOOL: &str = "list-available-workflows";
const JUDGE: &str = "judge-live";
const JUDGE_NAME: &str = "Workflow answer judge";
const JUDGE_MODEL: &str = "fixture-judge";
const TRACE: &str = "0123456789abcdef0123456789abcdef";
const PARENT_SPAN: &str = "abcdef0123456789";
const NO_AGENT_TERMINAL: &str = "Omit the final Responses status.";
const NO_JUDGE_TERMINAL: &str = "Omit the judge finish reason.";
const OUT_OF_RANGE_JUDGE: &str = "Return a score outside the configured scale.";
const SLOW_JUDGE: &str = "Delay the judge response for deadline coverage.";

#[derive(Default)]
struct Requests {
    generation: Vec<Value>,
    judge: Vec<Value>,
}

type Capture = Arc<Mutex<Requests>>;

struct Loopback {
    base: String,
    capture: Capture,
    server: JoinHandle<()>,
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Loopback {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let capture = Capture::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let app = Router::new()
            .route("/v1/responses", post(generate))
            .route("/v1/chat/completions", post(judge))
            .with_state(capture.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            base,
            capture,
            server,
        })
    }

    fn generation_only(&self, router: Router) -> Router {
        router.layer(Extension(ProviderEndpointOverride {
            base: self.base.clone(),
            key: "fixture-agent-key".to_owned(),
        }))
    }

    fn judge_calls(&self) -> usize {
        self.capture.lock().unwrap().judge.len()
    }
}

async fn generate(
    State(capture): State<Capture>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(headers["authorization"], "Bearer fixture-agent-key");
    let has_tool = body["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == TOOL));
    let continuation = body["input"].as_array().and_then(|input| {
        input
            .iter()
            .find(|item| item["type"] == "function_call_output")
    });
    let first = has_tool && continuation.is_none();
    if let Some(output) = continuation {
        assert_eq!(output["call_id"], "call-workflows");
        let result: Value = serde_json::from_str(output["output"].as_str().unwrap()).unwrap();
        assert!(result.get("workflows").is_some(), "{result}");
    }
    let input = body["input"].to_string();
    let fail = input.contains("Make the second step fail.");
    let fail_continuation = fail && continuation.is_some();
    let omit_terminal = !first && input.contains(NO_AGENT_TERMINAL);
    capture.lock().unwrap().generation.push(body);
    if fail_continuation {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error":"fixture continuation failure"})),
        );
    }
    let output = if first {
        let mut output = vec![json!({
            "type":"function_call", "id":"fc-workflows", "call_id":"call-workflows",
            "name":TOOL, "arguments":"{}"
        })];
        if fail {
            output.push(
                json!({"type":"message", "id":"msg-intermediate", "role":"assistant",
                "content":[{"type":"output_text", "text":"Not the final answer."}]}),
            );
        }
        output
    } else {
        vec![
            json!({"type":"message", "id":"msg-final", "role":"assistant",
            "content":[{"type":"output_text", "text": ANSWER}]}),
        ]
    };
    let mut response = json!({"id": if first {"resp-tool"} else {"resp-final"}, "output": output,
        "usage": {"input_tokens": 13, "output_tokens": 7, "total_tokens": 20}});
    if !omit_terminal {
        response["status"] = json!("completed");
    }
    (StatusCode::OK, Json(response))
}

async fn judge(
    State(capture): State<Capture>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer fixture-judge-key");
    assert_eq!(body["model"], JUDGE_MODEL);
    assert_eq!(
        body["messages"][0]["content"],
        format!("{INSTRUCTIONS}\n\nReturn a score between 0.5 and 0.9, inclusive.")
    );
    let prompt = body["messages"][1]["content"].as_str().unwrap();
    let omit_terminal = prompt.contains(NO_JUDGE_TERMINAL);
    let slow = prompt.contains(SLOW_JUDGE);
    let score = if prompt.contains(OUT_OF_RANGE_JUDGE) {
        0.25
    } else {
        0.73
    };
    capture.lock().unwrap().judge.push(body);
    if slow {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    let mut choice = json!({"message":{"content":json!({"score":score,"reason":"Faithful final answer."}).to_string()}});
    if !omit_terminal {
        choice["finish_reason"] = json!("stop");
    }
    Json(
        json!({"choices":[choice], "usage":{"prompt_tokens":21,"completion_tokens":11,"total_tokens":32}}),
    )
}

async fn publish_judge(router: &Router, pool: &PgPool) -> Result<String, Box<dyn Error>> {
    let body = json!({
        "id": JUDGE, "name": JUDGE_NAME, "type": "llm-judge", "instructions": INSTRUCTIONS,
        "model": {"provider":"openai", "name":JUDGE_MODEL},
        "defaultSampling": {"type":"ratio", "rate":0},
        "scoreRange": {"min": 0.5, "max": 0.9}
    });
    let (status, draft) = send(router, Method::POST, "/api/stored/scorers", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["id"], JUDGE);
    assert_eq!(draft["status"], "draft");
    let scope: (String, Option<String>) = sqlx::query_as(
        r#"SELECT "organizationId", "projectId" FROM scarlett_scorer_definitions WHERE id=$1"#,
    )
    .bind(JUDGE)
    .fetch_one(pool)
    .await?;
    assert_eq!(scope, ("local".to_owned(), Some(PROJECT.to_owned())));
    let latest = draft["resolvedVersionId"]
        .as_str()
        .ok_or("missing resolved version ID")?;
    let (status, published) = send(
        router,
        Method::POST,
        &format!("/api/stored/scorers/judge-live/versions/{latest}/activate"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["activeVersionId"], draft["resolvedVersionId"]);
    Ok(published["activeVersionId"]
        .as_str()
        .ok_or("missing active version ID")?
        .to_owned())
}

async fn seed(pool: &PgPool, active_version: &str) -> Result<(), sqlx::Error> {
    sqlx::query(r#"INSERT INTO scarlett_scorer_definitions (id, status, "activeVersionId", "authorId", "organizationId", "projectId", "createdAt", "updatedAt") VALUES
        ('judge-mismatched-version', 'published', $1, 'local', 'local', $2, now(), now()),
        ('judge-draft', 'draft', 'ver-draft', 'local', 'local', $2, now(), now()),
        ('judge-invalid-type', 'published', 'ver-invalid-type', 'local', 'local', $2, now(), now()),
        ('judge-empty-instructions', 'published', 'ver-empty-instructions', 'local', 'local', $2, now(), now()),
        ('judge-missing-model', 'published', 'ver-missing-model', 'local', 'local', $2, now(), now()),
        ('judge-foreign', 'published', 'ver-foreign', 'local', 'other-org', $2, now(), now()),
        ('judge-project', 'published', 'ver-project', 'local', 'local', 'other-project', now(), now())"#)
        .bind(active_version).bind(PROJECT).execute(pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_scorer_definition_versions (id, "scorerDefinitionId", "versionNumber", name, type, model, instructions, "createdAt") VALUES
        ('ver-unpublished-edit', 'judge-live', 2, $1, 'llm-judge', $2, 'Do not use this edit.', now()),
        ('ver-draft', 'judge-draft', 1, 'Draft judge', 'llm-judge', $2, $3, now()),
        ('ver-invalid-type', 'judge-invalid-type', 1, 'Invalid type', 'code', $2, $3, now()),
        ('ver-empty-instructions', 'judge-empty-instructions', 1, 'Empty instructions', 'llm-judge', $2, '', now()),
        ('ver-missing-model', 'judge-missing-model', 1, 'Missing model', 'llm-judge', NULL, $3, now()),
        ('ver-foreign', 'judge-foreign', 1, 'Foreign judge', 'llm-judge', $2, $3, now()),
        ('ver-project', 'judge-project', 1, 'Project judge', 'llm-judge', $2, $3, now())"#)
        .bind(JUDGE_NAME).bind(json!({"provider":"openai", "name":JUDGE_MODEL})).bind(INSTRUCTIONS)
        .execute(pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_scorer_definitions
        (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
        VALUES ('judge-retired','published','ver-retired','local','local',$1,now(),now())"#)
        .bind(PROJECT)
        .execute(pool).await?;
    sqlx::query(
        r#"INSERT INTO scarlett_scorer_definition_versions
        (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"createdAt")
        VALUES ('ver-retired','judge-retired',1,'Retired judge','llm-judge',$1,$2,now())"#,
    )
    .bind(json!({"provider":"scarlett","name":"openai/fixture-judge"}))
    .bind(INSTRUCTIONS)
    .execute(pool)
    .await?;
    Ok(())
}

fn live_override() -> Value {
    json!({"alias-not-the-id":{"scorer":JUDGE_NAME, "sampling":{"type":"none"}}})
}

fn request(run: &str, judge: Value) -> Value {
    json!({
        "messages":PROMPT, "model":"openai/gpt-4o-mini", "instructions":"Use the workflow listing.",
        "runId":run, "scorers":judge, "activeTools":[TOOL], "returnScorerData":true,
        "tracingOptions":{"traceId":TRACE,"parentSpanId":PARENT_SPAN}
    })
}

async fn read_run(router: &Router, run: &str) -> Result<Value, Box<dyn Error>> {
    read_run_for_project(router, LOCAL_PROJECT_ID, run).await
}

async fn read_run_for_project(
    router: &Router,
    project_id: &str,
    run: &str,
) -> Result<Value, Box<dyn Error>> {
    let (status, body) = send_for_project(
        router,
        Method::GET,
        &format!("/api/scores/run/{run}"),
        None,
        project_id,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["scores"].is_array(), "{body}");
    Ok(body["scores"].clone())
}

#[tokio::test]
async fn scoring_deadline_preserves_completed_and_uncertain_outcomes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    publish_judge(&router, &pool).await?;
    let model = Loopback::start().await?;
    let router = model.generation_only(router).layer(Extension(StoredJudgeConfig::gateway(
        &model.base, "fixture-judge-key",
    )?));
    let mut post = request("deadline-outcomes", json!({
        "a-local":{"scorer":"answer-similarity"},
        "b-judge":{"scorer":JUDGE,"sampling":{"type":"none"}}
    }));
    post["messages"] = json!(SLOW_JUDGE);
    let (status, body) = crate::units::stored_judge_runtime::LIVE_BUDGET.scope(
        std::time::Duration::from_secs(1),
        send(&router, Method::POST, GENERATE, Some(post)),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scorerOutcomes"][0]["scorerId"], "answer-similarity");
    assert_eq!(body["scorerOutcomes"][0]["status"], "not_scorable");
    assert_eq!(body["scorerOutcomes"][1]["scorerId"], JUDGE);
    assert_eq!(body["scorerOutcomes"][1]["reason"], "score evaluation outcome unknown");
    assert_eq!(model.judge_calls(), 1);
    Ok(())
}

#[tokio::test]
async fn mounted_generate_scores_only_the_completed_run_and_reads_the_durable_row()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let active_version = publish_judge(&router, &pool).await?;
    seed(&pool, &active_version).await?;
    let model = Loopback::start().await?;
    let off = model.generation_only(router);
    let on = off.clone().layer(Extension(StoredJudgeConfig::gateway(
        &model.base,
        "fixture-judge-key",
    )?));

    let run = "native-stored-judge-run";
    let post = request(run, live_override());
    let (status, body) = send(&on, Method::POST, GENERATE, Some(post.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["steps"][0]["finishReason"], "tool-calls");
    assert_eq!(body["text"], ANSWER);
    assert_eq!(body["usage"]["totalTokens"], 40);
    assert_eq!(body["totalUsage"]["totalTokens"], 40);
    assert!(body.get("scorerData").is_none());
    let data = &body["scoringData"];
    assert_eq!(
        data["input"]["inputMessages"],
        json!([{"role":"user","parts":[{"type":"text","text":PROMPT}]}])
    );
    let parts = data["output"][0]["parts"]
        .as_array()
        .ok_or("missing output parts")?;
    assert!(
        parts
            .iter()
            .any(|part| part["toolCallId"] == "call-workflows")
    );
    assert_eq!(parts.last().ok_or("empty scoring output")?["text"], ANSWER);
    assert_eq!(model.judge_calls(), 1);
    {
        let requests = model.capture.lock().unwrap();
        assert_eq!(requests.generation.len(), 2);
        let judged = requests.judge[0]["messages"][1]["content"]
            .as_str()
            .ok_or("missing judge input")?;
        let (input, output) = judged
            .strip_prefix("Input: ")
            .and_then(|prompt| prompt.split_once("\nOutput: "))
            .ok_or("missing completed messages")?;
        assert_eq!(serde_json::from_str::<Value>(input)?, data["input"]);
        assert_eq!(serde_json::from_str::<Value>(output)?, data["output"]);
    }
    let rows = read_run(&on, run).await?;
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    let score = &rows[0];
    assert_eq!(score["scorerId"], JUDGE);
    assert_eq!(
        score["scorer"],
        json!({"id":JUDGE,"name":JUDGE_NAME,"description":format!("Custom LLM judge scorer: {JUDGE_NAME}"),"type":"agent","hasJudge":true})
    );
    assert_eq!(score["score"], 0.73);
    assert_eq!(score["reason"], "Faithful final answer.");
    assert_eq!(
        score["analyzeStepResult"],
        json!({"score":0.73,"reason":"Faithful final answer."})
    );
    assert_eq!(score["runId"], run);
    assert_eq!(score["entityId"], "workflow-builder");
    assert_eq!(
        score["entity"],
        json!({"id":"workflow-builder","name":"Workflow Builder"})
    );
    assert_eq!(score["entityType"], "AGENT");
    assert_eq!(score["source"], "LIVE");
    assert_eq!(score["traceId"], TRACE);
    assert_eq!(score["metadata"]["parentSpanId"], PARENT_SPAN);
    assert!(
        score.get("spanId").is_none(),
        "a parent is not the scorer span"
    );
    assert_eq!(score["organizationId"], "local");
    assert_eq!(score["input"], data["input"]);
    assert_eq!(score["output"], data["output"]);
    assert_eq!(
        score["metadata"]["judgeUsage"],
        json!({"prompt_tokens":21,"completion_tokens":11,"total_tokens":32})
    );
    let owner: (String, Option<String>) =
        sqlx::query_as(r#"SELECT "userId", "projectId" FROM scarlett_scorers WHERE id = $1"#)
            .bind(score["id"].as_str().ok_or("missing score ID")?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(owner, ("local".to_owned(), Some(PROJECT.to_owned())));

    let (status, _) = send(&on, Method::POST, GENERATE, Some(post)).await?;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a used run id does not run again"
    );
    assert_eq!(
        model.judge_calls(),
        1,
        "the committed score is not reevaluated on replay"
    );
    assert_eq!(read_run(&on, run).await?, rows);

    assert_skips(&on, &off, &model).await?;
    assert_persistence_only_and_failed_write(&on, &pool, &model).await?;
    assert_terminal_and_run_id(&on, &pool, &model).await?;
    assert_lock_timeout(&on, &pool, &model).await?;
    assert_claim_contention(&on, &pool, &model).await?;
    let run = "live-keywords";
    let post = request(run, json!({
        "coverage":{"scorer":"keyword-coverage","keywords":["workflow", "missingword"]},
        "similarity":{"scorer":"answer-similarity"}
    }));
    let (status, body) = send(&off, Method::POST, GENERATE, Some(post)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scorerOutcomes"][0]["status"], "not_scorable");
    let scores = read_run(&off, run).await?;
    assert_eq!(scores[0]["scorerId"], "keyword-coverage");
    assert_eq!(scores[0]["score"], 0.5);
    let run = "live-large-input";
    let mut post = request(run, json!({
        "a-judge":{"scorer":JUDGE_NAME,"sampling":{"type":"none"}},
        "b-local":{"scorer":"keyword-coverage","keywords":["workflow", "missingword"]}
    }));
    post["messages"] = json!("x".repeat(70_000));
    let (status, body) = send(&on, Method::POST, GENERATE, Some(post)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = read_run(&on, run).await?;
    assert_eq!(scores.as_array().unwrap().len(), 1, "{scores}");
    assert_eq!(scores[0]["scorerId"], "keyword-coverage");
    assert_eq!(scores[0]["score"], 0.5);
    Ok(())
}

async fn assert_skips(on: &Router, off: &Router, model: &Loopback) -> Result<(), Box<dyn Error>> {
    let scoped_refs = json!({
        "judge-live":{"scorer":"missing"},
        "retired-provider":{"scorer":"judge-retired"},
        "default-zero":{"scorer":JUDGE},
        "explicit-zero":{"scorer":JUDGE,"sampling":{"type":"ratio","rate":0}},
        "foreign":{"scorer":"judge-foreign"}, "project":{"scorer":"judge-project"},
        "cross-version":{"scorer":"judge-mismatched-version"}, "draft":{"scorer":"judge-draft"}
    });
    for (router, run, refs) in [
        (on, "skipped", scoped_refs),
        (off, "disabled", live_override()),
    ] {
        let (status, body) = send(router, Method::POST, GENERATE, Some(request(run, refs))).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["text"], ANSWER);
        assert_eq!(
            body["scoringData"]["input"]["inputMessages"][0]["parts"][0]["text"],
            PROMPT
        );
        assert_eq!(read_run(router, run).await?, json!([]));
    }
    let mut failure = request("agent-failed", live_override());
    failure["messages"] = json!("Make the second step fail.");
    let (status, body) = send(on, Method::POST, GENERATE, Some(failure)).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(body.get("scoringData").is_none());
    assert_eq!(read_run(on, "agent-failed").await?, json!([]));
    assert_eq!(model.judge_calls(), 1);
    let (status, live) = send(on, Method::GET, "/api/scores/scorers/judge-live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live, Value::Null);
    let (status, live) = send(on, Method::GET, "/api/stored/scorers/judge-live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live["id"], JUDGE);
    assert_eq!(live["status"], "published");
    assert_eq!(live["name"], JUDGE_NAME);
    assert_eq!(live["type"], "llm-judge");
    assert_eq!(live["model"], json!({"provider":"openai","name":JUDGE_MODEL}));
    assert_eq!(live["instructions"], INSTRUCTIONS);
    let (status, registry) = send(on, Method::GET, "/api/scores/scorers", None).await?;
    assert_eq!(registry["answer-relevancy"]["isRegistered"], true);
    assert_eq!(registry["answer-similarity"]["scorer"]["config"]["hasJudge"], false);
    assert_eq!(status, StatusCode::OK);
    let stored = registry
        .as_object()
        .ok_or("registry is not an object")?
        .values()
        .filter(|entry| entry["source"] == "stored")
        .collect::<Vec<_>>();
    assert!(stored.is_empty(), "{registry}");
    for id in [
        "judge-foreign",
        "judge-project",
        "judge-mismatched-version",
        "judge-invalid-type",
        "judge-empty-instructions",
        "judge-missing-model",
    ] {
        assert!(registry.get(id).is_none(), "{registry}");
    }
    Ok(())
}

async fn assert_claim_contention(
    on: &Router,
    pool: &PgPool,
    model: &Loopback,
) -> Result<(), Box<dyn Error>> {
    let run = "judge-claim-contention";
    let mut hash = Sha256::new();
    for field in ["stored-agent-judge-v2", "local", "local", PROJECT, "workflow-builder", run, JUDGE] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    let id = uuid::Builder::from_custom_bytes(bytes).into_uuid();
    let mut lock = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("live-score:{id}"))
        .execute(&mut *lock).await?;
    let calls = model.judge_calls();
    let (status, body) = send(on, Method::POST, GENERATE, Some(request(run, live_override()))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scorerOutcomes"][0]["status"], "failed");
    assert_eq!(body["scorerOutcomes"][0]["reason"], "score evaluation in progress");
    assert_eq!(model.judge_calls(), calls);
    assert_eq!(read_run(on, run).await?, json!([]));
    lock.rollback().await?;
    Ok(())
}

async fn assert_persistence_only_and_failed_write(
    on: &Router,
    pool: &PgPool,
    model: &Loopback,
) -> Result<(), Box<dyn Error>> {
    let mut body = score_body(super::SCORE_ID, "caller-run", 0.12, "caller", "EXTERNAL");
    body["score"]["scorerId"] = json!(JUDGE);
    body["score"]["reason"] = json!("Caller-provided reason.");
    let (status, saved) = send(on, Method::POST, "/api/scores", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let written = read_run(on, "caller-run").await?;
    assert_eq!(written[0]["score"], 0.12);
    assert_eq!(written[0]["reason"], "Caller-provided reason.");
    assert_eq!(written[0]["scorer"], json!({"name":"accuracy"}));
    assert_eq!(model.judge_calls(), 1);

    sqlx::query(r#"ALTER TABLE scarlett_scorers ADD CONSTRAINT rejected_fixture_score CHECK ("runId" <> 'write-rejected')"#)
        .execute(pool).await?;
    let failed_write = request("write-rejected", live_override());
    let (status, body) = send(on, Method::POST, GENERATE, Some(failed_write)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], ANSWER);
    assert!(body["scoringData"]["output"].is_array());
    assert!(body.get("scorerData").is_none());
    assert_eq!(body["scorerOutcomes"][0]["scorerId"], JUDGE);
    assert_eq!(body["scorerOutcomes"][0]["status"], "failed");
    assert_eq!(body["scorerOutcomes"][0]["reason"], "score persistence failed");
    assert_eq!(
        model.judge_calls(),
        2,
        "the judge succeeded before the rejected insert"
    );
    assert_eq!(read_run(on, "write-rejected").await?, json!([]));
    Ok(())
}

async fn assert_terminal_and_run_id(
    on: &Router,
    pool: &PgPool,
    model: &Loopback,
) -> Result<(), Box<dyn Error>> {
    let calls = model.judge_calls();
    for (run, prompt, active_tools) in [
        ("", PROMPT, true),
        ("agent-no-terminal", NO_AGENT_TERMINAL, false),
        ("judge-no-terminal", NO_JUDGE_TERMINAL, true),
        ("judge-score-outside-range", OUT_OF_RANGE_JUDGE, true),
    ] {
        let mut payload = request(run, live_override());
        payload["messages"] = json!(prompt);
        if !active_tools {
            payload["activeTools"] = json!([]);
        }
        let (status, body) = send(on, Method::POST, GENERATE, Some(payload)).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["runId"], run);
        assert_eq!(body["text"], ANSWER);
        assert!(body["scoringData"]["output"].is_array());
        if run.is_empty() {
            let empty_id_rows: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM public.scarlett_scorers WHERE "runId" = ''"#,
            )
            .fetch_one(pool)
            .await?;
            assert_eq!(empty_id_rows, 0);
        } else {
            assert_eq!(read_run(on, run).await?, json!([]));
        }
        let expected = match prompt {
            NO_JUDGE_TERMINAL => calls + 1,
            OUT_OF_RANGE_JUDGE => calls + 2,
            _ => calls,
        };
        assert_eq!(model.judge_calls(), expected);
    }
    Ok(())
}

async fn assert_lock_timeout(
    on: &Router,
    pool: &PgPool,
    model: &Loopback,
) -> Result<(), Box<dyn Error>> {
    let calls = model.judge_calls();
    let mut lock = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_scorers IN SHARE MODE")
        .execute(&mut *lock)
        .await?;
    let run = "write-locked";
    let (status, body) = send(
        on,
        Method::POST,
        GENERATE,
        Some(request(run, live_override())),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], ANSWER);
    assert_eq!(model.judge_calls(), calls + 1);
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_locks WHERE relation = 'public.scarlett_scorers'::regclass AND mode = 'RowExclusiveLock' AND NOT granted")
        .fetch_one(&mut *lock).await?;
    assert_eq!(
        pending, 0,
        "the insert must not remain queued after generate returns"
    );
    lock.rollback().await?;
    assert_eq!(read_run(on, run).await?, json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_generate_scopes_judge_cache_and_scores_by_project() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    publish_judge(&router, &pool).await?;
    let model = Loopback::start().await?;
    let off = model.generation_only(router);
    let on = off.clone().layer(Extension(StoredJudgeConfig::gateway(
        &model.base,
        "fixture-judge-key",
    )?));

    let mut keys = Vec::new();
    for (project_id, run) in [
        (LOCAL_PROJECT_ID, "project-scope-local"),
        (OTHER_PROJECT_ID, "project-scope-other"),
    ] {
        if project_id == OTHER_PROJECT_ID {
            let (status, body) = send_for_project(
                &on,
                Method::POST,
                GENERATE,
                Some(request("foreign-judge-probe", live_override())),
                project_id,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(read_run_for_project(&on, project_id, "foreign-judge-probe").await?, json!([]));
            sqlx::query(r#"UPDATE scarlett_scorer_definitions SET "projectId"=$1 WHERE id=$2"#)
                .bind(project_id)
                .bind(JUDGE)
                .execute(&pool)
                .await?;
        }
        let (status, body) = send_for_project(
            &on,
            Method::POST,
            GENERATE,
            Some(request(run, live_override())),
            project_id,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["text"], ANSWER);
        let rows = read_run_for_project(&on, project_id, run).await?;
        assert_eq!(rows.as_array().map(Vec::len), Some(1), "{rows}");
        assert_eq!(rows[0]["projectId"], project_id);
        keys.push(rows[0]["id"].as_str().ok_or("missing score ID")?.to_owned());
    }
    assert_eq!(model.judge_calls(), 2);
    let requests = model.capture.lock().unwrap();
    assert_ne!(
        requests.judge[0]["prompt_cache_key"], requests.judge[1]["prompt_cache_key"],
        "an identical judge prompt in another project must not share the gateway cache key"
    );
    assert_ne!(keys[0], keys[1]);
    drop(requests);
    for (key, project_id) in keys.iter().zip([LOCAL_PROJECT_ID, OTHER_PROJECT_ID]) {
        let stored_project: Option<String> =
            sqlx::query_scalar(r#"SELECT "projectId" FROM scarlett_scorers WHERE id = $1"#)
                .bind(key)
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_project.as_deref(), Some(project_id));
    }
    Ok(())
}

#[tokio::test]
async fn mounted_stored_judge_sends_exact_schema_and_requires_owned_published_definition()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    publish_judge(&router, &pool).await?;
    let model = Loopback::start().await?;
    let off = model.generation_only(router);
    let on = off.clone().layer(Extension(StoredJudgeConfig::gateway(
        &model.base,
        "fixture-judge-key",
    )?));

    let (status, body) = send(
        &on,
        Method::POST,
        GENERATE,
        Some(request("schema-valid", live_override())),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], ANSWER);
    let schema = json!({
        "type":"json_schema",
        "json_schema":{
            "name":"judge",
            "strict":true,
            "schema":{
                "type":"object",
                "additionalProperties":false,
                "required":["score", "reason"],
                "properties":{
                    "score":{"type":"number"},
                    "reason":{"type":"string"}
                }
            }
        }
    });
    {
        let requests = model.capture.lock().unwrap();
        assert_eq!(requests.judge.len(), 1);
        assert_eq!(requests.judge[0]["response_format"], schema);
    }
    let baseline = read_run(&on, "schema-valid").await?;
    assert_eq!(baseline.as_array().map(Vec::len), Some(1), "{baseline}");
    assert_eq!(baseline[0]["scorerId"], JUDGE);
    assert_eq!(baseline[0]["score"], 0.73);

    sqlx::query(
        r#"UPDATE scarlett_scorer_definitions SET "organizationId"='other-org' WHERE id=$1"#,
    )
    .bind(JUDGE)
    .execute(&pool)
    .await?;
    let (owner, status): (String, String) = sqlx::query_as(
        r#"SELECT "organizationId", status FROM scarlett_scorer_definitions WHERE id=$1"#,
    )
    .bind(JUDGE)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (owner.as_str(), status.as_str()),
        ("other-org", "published")
    );
    let (status, body) = send(
        &on,
        Method::POST,
        GENERATE,
        Some(request("foreign-owner", live_override())),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], ANSWER);
    assert_eq!(read_run(&on, "foreign-owner").await?, json!([]));
    assert_eq!(
        model.judge_calls(),
        1,
        "foreign-owned judges are not called"
    );

    sqlx::query(
        r#"UPDATE scarlett_scorer_definitions SET "organizationId"='local', status='draft' WHERE id=$1"#,
    )
    .bind(JUDGE)
    .execute(&pool)
    .await?;
    let (owner, status): (String, String) = sqlx::query_as(
        r#"SELECT "organizationId", status FROM scarlett_scorer_definitions WHERE id=$1"#,
    )
    .bind(JUDGE)
    .fetch_one(&pool)
    .await?;
    assert_eq!((owner.as_str(), status.as_str()), ("local", "draft"));
    let (status, body) = send(
        &on,
        Method::POST,
        GENERATE,
        Some(request("unpublished", live_override())),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], ANSWER);
    assert_eq!(read_run(&on, "unpublished").await?, json!([]));
    assert_eq!(model.judge_calls(), 1, "draft judges are not called");
    Ok(())
}
