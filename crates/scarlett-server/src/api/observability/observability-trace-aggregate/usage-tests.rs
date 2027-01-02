use super::{FIXTURE_PROJECT, Result, fixture, router_for, seed, submit, window};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

const INPUT: &str = "scarlett_model_total_input_tokens";
const OUTPUT: &str = "scarlett_model_total_output_tokens";
const REASONING: &str = "scarlett_model_output_reasoning_tokens";
const CACHE_READ: &str = "scarlett_model_input_cache_read_tokens";
const CACHE_WRITE: &str = "scarlett_model_input_cache_write_tokens";

fn sample(id: &str, trace: &str, name: &str, value: impl Into<Value>) -> Value {
    json!({"metricId":id,"traceId":trace,"spanId":"missing-span","name":name,"value":value.into(),
           "usageId":"shared-usage-id","timestamp":"1999-12-31T23:59:59Z"})
}

fn price(mut payload: Value, amount: impl Into<Value>, unit: impl Into<Value>) -> Value {
    payload["estimatedCost"] = amount.into();
    payload["costUnit"] = unit.into();
    payload
}

fn with_error(mut payload: Value, error: impl Into<Value>) -> Value {
    payload["costMetadata"] = json!({"error":error.into()});
    payload
}

async fn insert_metrics<'a>(
    pool: &PgPool,
    events: impl IntoIterator<Item = (&'a str, i32, Value)>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    for (physical_id, seconds, payload) in events {
        sqlx::query(r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp",project_id)
            VALUES ('metric',$1,$2,timestamptz '2026-02-10T00:00:00Z' + $3::int * interval '1 second',$4)"#)
            .bind(physical_id).bind(payload).bind(seconds).bind(FIXTURE_PROJECT).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn token_samples_follow_the_selected_trace_and_earliest_eligible_logical_id() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"a","env":"keep","minute":0,"elapsed":5},
            {"id":"b","env":"keep","minute":1,"elapsed":5},
            {"id":"c","env":"keep","minute":2,"elapsed":5},
            {"id":"excluded","env":"skip","minute":0,"elapsed":5},
            {"id":"pending","env":"keep","minute":0},
            {"id":"superseded","env":"keep","minute":0,"elapsed":5}
        ]),
    )
    .await?;
    seed(
        &fx.pool,
        json!([
            {"id":"superseded","span":"new","env":"keep","minute":3,"elapsed":5}
        ]),
    )
    .await?;
    sqlx::query(r#"UPDATE public.scarlett_ai_spans SET attributes = '{"usage":{"inputTokens":700},"costContext":{"estimatedCost":900,"costUnit":"USD"}}' WHERE "traceId" = 'c'"#)
        .execute(&fx.pool).await?;
    let mut foreign_org = sample("retry", "a", INPUT, 600);
    foreign_org["organizationId"] = json!("peer");
    let mut foreign_user = sample("foreign-user", "a", INPUT, 500);
    foreign_user["userId"] = json!("peer");
    insert_metrics(
        &fx.pool,
        [
            (
                "retry-earlier-but-outside",
                -1,
                sample("retry", "a", INPUT, 900),
            ),
            ("z-eligible-first", 0, sample("retry", "a", INPUT, 4)),
            ("a-eligible-retry", 60, sample("retry", "b", INPUT, 400)),
            (
                "output-a",
                30,
                price(sample("output-a", "a", OUTPUT, 4), 0.25, "USD"),
            ),
            ("reasoning-a", 50, sample("reasoning-a", "a", REASONING, 2)),
            ("cache-a", 50, sample("cache-a", "a", CACHE_READ, 6)),
            ("output-b", 50, sample("output-b", "b", OUTPUT, 8)),
            ("cache-write-c", 0, sample("cache-a", "c", CACHE_WRITE, 99)),
            ("excluded", 0, sample("output-a", "excluded", INPUT, 800)),
            ("pending", 0, sample("pending", "pending", INPUT, 90)),
            (
                "superseded",
                0,
                sample("superseded", "superseded", INPUT, 90),
            ),
            ("foreign-org", 0, foreign_org),
            ("foreign-user", 0, foreign_user),
        ],
    )
    .await?;
    let request = json!({"timeRange":window(),
        "where":{"op":"eq","left":{"path":"environment"},"right":{"literal":"keep"}},
        "measures":["count","tokens.input.sum","tokens.input.avg","tokens.output.sum","tokens.output.avg",
                    "tokens.total.sum","tokens.total.avg","tokens.reasoning.sum","tokens.reasoning.avg",
                    "tokens.cached.sum","tokens.cached.avg"]});
    let before = submit(&app, request.clone(), StatusCode::OK).await?;
    assert_eq!(
        before,
        json!({"rows":[{"measures":{
        "count":3,"tokens.input.sum":4,"tokens.input.avg":2,"tokens.output.sum":12,"tokens.output.avg":6,
        "tokens.total.sum":16,"tokens.total.avg":8,"tokens.reasoning.sum":2,"tokens.reasoning.avg":1,
        "tokens.cached.sum":6,"tokens.cached.avg":3}}],"truncated":false})
    );
    insert_metrics(&fx.pool, [("late", 240, sample("late", "a", INPUT, 8))]).await?;
    assert_eq!(
        submit(&app, request, StatusCode::OK).await?,
        json!({"rows":[{"measures":{
        "count":3,"tokens.input.sum":12,"tokens.input.avg":6,"tokens.output.sum":12,"tokens.output.avg":6,
        "tokens.total.sum":24,"tokens.total.avg":12,"tokens.reasoning.sum":2,"tokens.reasoning.avg":1,
        "tokens.cached.sum":6,"tokens.cached.avg":3}}],"truncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn cost_counts_covered_usage_traces_and_compares_only_priced_total_units() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"empty-unit","env":"empty-unit","minute":0,"elapsed":1},
            {"id":"missing-unit","env":"missing-unit","minute":0,"elapsed":1},
            {"id":"mixed","env":"mixed","minute":0,"elapsed":1},
            {"id":"none","env":"none","minute":0,"elapsed":1},
            {"id":"single-a","env":"single","minute":0,"elapsed":1},
            {"id":"single-b","env":"single","minute":0,"elapsed":1},
            {"id":"single-c","env":"single","minute":0,"elapsed":1},
            {"id":"single-d","env":"single","minute":0,"elapsed":1},
            {"id":"single-e","env":"single","minute":0,"elapsed":1},
            {"id":"unpriced","env":"unpriced","minute":0,"elapsed":1},
            {"id":"zero","env":"zero","minute":0,"elapsed":1}
        ]),
    )
    .await?;
    let i = |id, trace| sample(id, trace, INPUT, 1);
    let o = |id, trace| sample(id, trace, OUTPUT, 1);
    insert_metrics(
        &fx.pool,
        [
            ("e1", 10, price(i("e1", "empty-unit"), 0.5, "")),
            ("mu1", 10, price(i("mu1", "missing-unit"), 0.25, "USD")),
            ("mu2", 10, price(o("mu2", "missing-unit"), 4, Value::Null)),
            ("m1", 10, price(i("m1", "mixed"), 0.25, "USD")),
            ("m2", 10, price(o("m2", "mixed"), 0.5, "usd")),
            ("a1", 10, price(i("a1", "single-a"), 0, "USD")),
            (
                "a2",
                10,
                with_error(price(o("a2", "single-a"), 0.25, "USD"), Value::Null),
            ),
            (
                "a3",
                10,
                with_error(
                    price(sample("a3", "single-a", REASONING, 1), 16, "EUR"),
                    true,
                ),
            ),
            (
                "b1",
                10,
                with_error(price(i("b1", "single-b"), 0.75, "USD"), "partial_cost"),
            ),
            (
                "c1",
                10,
                with_error(price(i("c1", "single-c"), 5, "EUR"), false),
            ),
            ("c2", 10, price(o("c2", "single-c"), 4, Value::Null)),
            ("d1", 10, sample("d1", "single-d", CACHE_READ, 1)),
            ("u1", 10, i("u1", "unpriced")),
            ("z1", 10, price(sample("z1", "zero", INPUT, 0), 0, "USD")),
            ("z2", 10, price(o("z2", "zero"), Value::Null, "EUR")),
        ],
    )
    .await?;
    let request = json!({"timeRange":window(),"groupBy":["environment"],
        "measures":["count","tokens.input.sum","cost.sum","cost.avg"],
        "orderBy":{"field":"environment","direction":"asc"}});
    let row = |environment, count, input, sum, avg, coverage, unit| {
        json!({
            "dimensions":{"environment":environment},
            "measures":{"count":count,"tokens.input.sum":input,"cost.sum":sum,"cost.avg":avg},
            "cost":{"coverage":coverage,"unit":unit}
        })
    };
    assert_eq!(
        submit(&app, request, StatusCode::OK).await?,
        json!({"rows":[
        row("empty-unit", 1, Some(1), json!(0.5), json!(0.5), json!(1), Some("")),
        row("missing-unit", 1, Some(1), json!(0.25), json!(0.25), json!(0), Some("USD")),
        row("mixed", 1, Some(1), Value::Null, Value::Null, json!(1), Some("mixed")),
        row("none", 1, None, Value::Null, Value::Null, Value::Null, None),
        row("single", 5, Some(3), json!(1), json!(0.5), json!(0.25), Some("USD")),
        row("unpriced", 1, Some(1), Value::Null, Value::Null, json!(0), None),
        row("zero", 1, Some(0), json!(0), json!(0), json!(1), Some("USD"))
    ],"truncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn usage_having_and_cost_order_rank_groups_before_observed_bucket_expansion() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"a1","env":"A","minute":0,"elapsed":1},
            {"id":"a2","env":"A","minute":2,"elapsed":1},
            {"id":"b1","env":"B","minute":1,"elapsed":1},
            {"id":"c1","env":"C","minute":1,"elapsed":1}
        ]),
    )
    .await?;
    insert_metrics(
        &fx.pool,
        [
            ("a1", 120, price(sample("a1", "a1", INPUT, 2), 0.25, "USD")),
            (
                "a2",
                240,
                with_error(
                    price(sample("a2", "a2", INPUT, 4), 0.5, "EUR"),
                    "partial_cost",
                ),
            ),
            ("b1", 90, price(sample("b1", "b1", INPUT, 5), 0, "USD")),
            ("c1", 120, price(sample("c1", "c1", INPUT, 4), 0.75, "USD")),
        ],
    )
    .await?;
    let mut request = json!({"timeRange":window(),"groupBy":["environment"],"interval":"1m","limit":1,
        "measures":["tokens.input.sum","cost.sum"],
        "having":{"op":"gte","left":{"path":"${tokens.input.sum}"},"right":{"literal":5}},
        "orderBy":{"field":"${tokens.input.sum}","direction":"desc"}});
    let a = json!({"dimensions":{"environment":"A"},"bucket":"2026-02-10T00:00:00.000Z",
        "measures":{"tokens.input.sum":2,"cost.sum":0.25},"cost":{"coverage":1,"unit":"USD"}});
    let a2 = json!({"dimensions":{"environment":"A"},"bucket":"2026-02-10T00:02:00.000Z",
        "measures":{"tokens.input.sum":4,"cost.sum":0.5},"cost":{"coverage":0,"unit":"EUR"}});
    let b = json!({"dimensions":{"environment":"B"},"bucket":"2026-02-10T00:01:00.000Z",
        "measures":{"tokens.input.sum":5,"cost.sum":0},"cost":{"coverage":1,"unit":"USD"}});
    assert_eq!(
        submit(&app, request.clone(), StatusCode::OK).await?,
        json!({"rows":[a,a2],"truncated":true})
    );
    request["limit"] = 2.into();
    let all = json!({"rows":[a,a2,b],"truncated":false});
    assert_eq!(submit(&app, request.clone(), StatusCode::OK).await?, all);
    request["orderBy"] = json!({"field":"${cost.sum}","direction":"asc"});
    request["limit"] = 1.into();
    assert_eq!(
        submit(&app, request.clone(), StatusCode::OK).await?,
        json!({"rows":[b],"truncated":true})
    );

    let mut cost_having = request.clone();
    cost_having["having"] = json!({"op":"lte","left":{"path":"cost.sum"},"right":{"literal":0}});
    assert_eq!(
        submit(&app, cost_having.clone(), StatusCode::OK).await?,
        json!({"rows":[b],"truncated":false})
    );
    cost_having["having"]["right"]["literal"] = "0".into();
    let invalid = submit(&app, cost_having, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(invalid["issues"][0]["code"], "invalid_literal");

    request["orderBy"] = json!({"field":"tokens.input.sum","direction":"desc"});
    request["timeRange"] =
        json!({"from":"2026-02-10T00:00:00.001Z","to":"2026-02-10T16:40:00.000Z"});
    request["limit"] = 10.into();
    assert_eq!(submit(&app, request.clone(), StatusCode::OK).await?, all);
    request["limit"] = 11.into();
    let body = submit(&app, request.clone(), StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(body["issues"][0]["code"], "too_many_rows");
    assert_eq!(body["issues"][0]["path"], json!(["limit"]));
    request["timeRange"]["to"] = "2026-02-10T16:40:00.001Z".into();
    let body = submit(&app, request, StatusCode::UNPROCESSABLE_ENTITY).await?;
    assert_eq!(body["issues"][0]["code"], "too_many_buckets");
    assert_eq!(body["issues"][0]["path"], json!(["interval"]));
    Ok(())
}

fn selected(environment: &str, measures: &[&str]) -> Value {
    json!({"timeRange":window(),"measures":measures,
        "where":{"op":"eq","left":{"path":"environment"},"right":{"literal":environment}}})
}

#[tokio::test]
async fn token_only_buckets_reduce_prices_without_emitting_cost() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([{"id":"priced","env":"priced","minute":0,"elapsed":1}]),
    )
    .await?;
    insert_metrics(
        &fx.pool,
        [(
            "priced-first",
            0,
            price(sample("priced-first", "priced", INPUT, 1), 1e308, "USD"),
        )],
    )
    .await?;
    let unbucketed = selected("priced", &["tokens.input.sum"]);
    let mut bucketed = unbucketed.clone();
    bucketed["interval"] = "1m".into();
    assert_eq!(
        submit(&app, bucketed.clone(), StatusCode::OK).await?,
        json!({"rows":[
        {"bucket":"2026-02-10T00:00:00.000Z","measures":{"tokens.input.sum":1}}
    ],"truncated":false})
    );

    insert_metrics(
        &fx.pool,
        [(
            "priced-second",
            1,
            price(sample("priced-second", "priced", INPUT, 1), 1e308, "USD"),
        )],
    )
    .await?;
    assert_eq!(
        submit(&app, unbucketed, StatusCode::OK).await?,
        json!({"rows":[
        {"measures":{"tokens.input.sum":2}}
    ],"truncated":false})
    );
    assert_eq!(
        submit(&app, bucketed, StatusCode::INTERNAL_SERVER_ERROR).await?,
        json!({"error":"Error aggregating traces"})
    );
    Ok(())
}

#[tokio::test]
async fn usage_numbers_are_binary64_and_sql_overflow_is_not_a_null_measure() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"rounded","env":"rounded","minute":0,"elapsed":1},
            {"id":"huge","env":"huge","minute":0,"elapsed":1},
            {"id":"sum-a","env":"huge-sum","minute":0,"elapsed":1},
            {"id":"sum-b","env":"huge-sum","minute":1,"elapsed":1},
            {"id":"wrong-value","env":"wrong-value","minute":0,"elapsed":1},
            {"id":"wrong-price","env":"wrong-price","minute":0,"elapsed":1}
        ]),
    )
    .await?;
    insert_metrics(
        &fx.pool,
        [
            (
                "rounded-in",
                0,
                sample("rounded-in", "rounded", INPUT, 9_007_199_254_740_993_i64),
            ),
            (
                "rounded-out",
                0,
                sample("rounded-out", "rounded", OUTPUT, 0.5),
            ),
            (
                "negative",
                0,
                sample("negative", "rounded", REASONING, -0.25),
            ),
            ("huge-in", 0, sample("huge-in", "huge", INPUT, 1e308)),
            ("huge-out", 0, sample("huge-out", "huge", OUTPUT, 1e308)),
            ("sum-a", 0, sample("sum-a", "sum-a", INPUT, 1e308)),
            ("sum-b", 0, sample("sum-b", "sum-b", INPUT, 1e308)),
            (
                "wrong-value",
                0,
                sample("wrong-value", "wrong-value", INPUT, "7"),
            ),
            (
                "missing-logical-id",
                0,
                json!({"traceId":"wrong-value","name":INPUT,"value":7}),
            ),
            (
                "wrong-amount",
                0,
                price(sample("wrong-amount", "wrong-price", INPUT, 2), "0", "USD"),
            ),
            (
                "wrong-unit",
                0,
                price(sample("wrong-unit", "wrong-price", OUTPUT, 1), 0, true),
            ),
        ],
    )
    .await?;
    let rounded = selected(
        "rounded",
        &[
            "tokens.input.sum",
            "tokens.output.avg",
            "tokens.reasoning.sum",
        ],
    );
    assert_eq!(
        submit(&app, rounded, StatusCode::OK).await?,
        json!({"rows":[{"measures":{
        "tokens.input.sum":9_007_199_254_740_992_i64,"tokens.output.avg":0.5,
        "tokens.reasoning.sum":-0.25}}],"truncated":false})
    );
    let huge = selected("huge", &["tokens.input.sum"]);
    assert_eq!(
        submit(&app, huge, StatusCode::OK).await?,
        json!({"rows":[{"measures":{
        "tokens.input.sum":1e308}}],"truncated":false})
    );
    for r in [
        selected("huge", &["tokens.total.sum"]),
        selected("huge-sum", &["tokens.input.sum"]),
    ] {
        assert_eq!(
            submit(&app, r, StatusCode::INTERNAL_SERVER_ERROR).await?,
            json!({"error":"Error aggregating traces"})
        );
    }
    let mut bucketed = selected("huge-sum", &["tokens.input.sum"]);
    bucketed["interval"] = "1m".into();
    assert_eq!(
        submit(&app, bucketed, StatusCode::OK).await?,
        json!({"rows":[
        {"bucket":"2026-02-10T00:00:00.000Z","measures":{"tokens.input.sum":1e308}},
        {"bucket":"2026-02-10T00:01:00.000Z","measures":{"tokens.input.sum":1e308}}
    ],"truncated":false})
    );
    let wrong_value = selected("wrong-value", &["tokens.input.sum"]);
    assert_eq!(
        submit(&app, wrong_value, StatusCode::OK).await?,
        json!({"rows":[{"measures":{
        "tokens.input.sum":null}}],"truncated":false})
    );
    let wrong_price = selected("wrong-price", &["tokens.input.sum", "cost.sum"]);
    assert_eq!(
        submit(&app, wrong_price, StatusCode::OK).await?,
        json!({"rows":[{"measures":{
        "tokens.input.sum":2,"cost.sum":null},"cost":{"coverage":0,"unit":null}}],"truncated":false})
    );
    let missing = selected("missing", &["tokens.input.avg", "cost.avg"]);
    assert_eq!(
        submit(&app, missing, StatusCode::OK).await?,
        json!({"rows":[],"truncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn cost_unit_encoding_shares_the_response_budget_without_charging_lookahead() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([
            {"id":"normal","env":"a","minute":0,"elapsed":1},
            {"id":"huge","env":"b","minute":0,"elapsed":1}
        ]),
    )
    .await?;
    insert_metrics(
        &fx.pool,
        [
            (
                "normal",
                0,
                price(sample("normal", "normal", INPUT, 1), 0, "USD"),
            ),
            (
                "huge",
                0,
                price(sample("huge", "huge", INPUT, 1), 0, "temporary-unit"),
            ),
        ],
    )
    .await?;
    sqlx::query(
        r#"UPDATE public.scarlett_observability_events
        SET payload = jsonb_set(payload, '{costUnit}', to_jsonb(repeat('"', $1)))
        WHERE kind = 'metric' AND id = 'huge'"#,
    )
    .bind((super::super::sql::BYTE_CAP / 2) as i32)
    .execute(&fx.pool)
    .await?;
    let mut request = json!({"timeRange":window(),"groupBy":["environment"],"limit":1,
        "orderBy":{"field":"environment","direction":"asc"},"measures":["cost.sum"]});
    assert_eq!(
        submit(&app, request.clone(), StatusCode::OK).await?,
        json!({"rows":[
        {"dimensions":{"environment":"a"},"measures":{"cost.sum":0},"cost":{"coverage":1,"unit":"USD"}}
    ],"truncated":true})
    );
    request["limit"] = 2.into();
    assert_eq!(
        submit(&app, request, StatusCode::SERVICE_UNAVAILABLE).await?,
        json!({
            "code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"
        })
    );
    Ok(())
}

#[tokio::test]
async fn count_and_time_to_first_need_no_metric_storage() -> Result<()> {
    let fx = fixture().await?;
    let app = router_for(&fx).await?;
    seed(
        &fx.pool,
        json!([{"id":"a","env":"a","minute":0,"elapsed":7,"token":3,"chunk":5}]),
    )
    .await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_observability_events RENAME TO not_available_to_aggregate",
    )
    .execute(&fx.pool)
    .await?;
    let request = selected(
        "a",
        &[
            "count",
            "duration.avg",
            "timeToFirstToken.avg",
            "timeToFirstChunk.avg",
        ],
    );
    assert_eq!(
        submit(&app, request, StatusCode::OK).await?,
        json!({"rows":[{"measures":{
        "count":1,"duration.avg":7,"timeToFirstToken.avg":3,"timeToFirstChunk.avg":5}}],"truncated":false})
    );
    Ok(())
}
