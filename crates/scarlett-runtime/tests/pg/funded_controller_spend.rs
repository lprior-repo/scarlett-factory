//! Drives `FundedControllerProvider` through the real chat provider against a
//! scripted local endpoint, with the ledger in PostgreSQL.
use std::{error::Error, sync::Arc};

use futures::StreamExt;
use scarlett_runtime::{
    funding_policy::{FundedRun, FundingAuthorization, FundingPolicy},
    pg::factory_dispatch_leases::{
        LeaseIdentity, PendingClaimUpdate, PendingStartFailure, complete_pending_start,
        fail_pending_start, update_pending_claim,
    },
    pg::work_item_funding::{
        AttemptIdentity, FundingError, fund_attempt_in, hold_dead_lease_tickets, mark_unknown,
        overruns, reconcile_ticket, release_ended_attempts, reserve_initial_attempt,
        reserve_next_call, settle_call, unsettled_tickets,
    },
    providers::{
        FundableAsyncChatProvider, RequestCosts, RigChatProvider,
        funded_controller::{FundedControllerProvider, settle_unpriced_calls},
    },
    turn::controller_chat::{AsyncChatProvider, AsyncChatReply, CancelFlag},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::factory_schema;
use super::work_item_funding::{ITEM, ORG, PROJECT, TestResult, schema_setup, setup};

const GRANT: i64 = 100;
const TURN: &str = "factory-kickoff:item-funding";

/// One micro-USD per token, half that for cached input.
fn unit_pricing() -> Value {
    json!({
        "inputMicrousdPerMillion": 1_000_000,
        "outputMicrousdPerMillion": 1_000_000,
        "cachedInputReadMicrousdPerMillion": 500_000,
        "cacheWriteMicrousdPerMillion": 0
    })
}

fn authorization(
    per_call_max: i64,
    pricing: Option<Value>,
) -> Result<FundingAuthorization, Box<dyn Error>> {
    let mut entry = json!({
        "logicalTurnId": TURN, "providerFundingScope": "bill-scope", "provider": "gateway",
        "model": "model", "credentialScope": "system", "orgId": ORG, "projectId": PROJECT,
        "workItemId": ITEM, "limitMicrousd": GRANT, "perCallMaxMicrousd": per_call_max,
        "retryPolicy": {"generationCap": 1, "reservationMicrousd": GRANT, "retryDelayMs": 0}
    });
    if let Some(pricing) = pricing {
        entry["pricing"] = pricing;
    }
    let bytes = serde_json::to_vec(&json!({"entries": [entry]}))?;
    let run = FundedRun {
        logical_turn_id: TURN,
        org_id: ORG,
        project_id: PROJECT,
        work_item_id: ITEM,
    };
    Ok(FundingPolicy::from_json(&bytes)?.authorize(run, "bill-scope")?)
}

fn completion(model: &str, usage: Option<Value>) -> String {
    let text = json!({"id":"c","object":"chat.completion.chunk","model":model,
        "choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]});
    let usage = usage
        .map(|usage| {
            let chunk = json!({"id":"c","object":"chat.completion.chunk","model":model,
                "choices":[],"usage":usage});
            format!("data: {chunk}\n\n")
        })
        .unwrap_or_default();
    format!("data: {text}\n\n{usage}data: [DONE]\n\n")
}

/// 4 uncached + 2 cached input and 5 output tokens: 4 + 1 + 5 = 10 micro-USD.
fn ten_microusd() -> Value {
    json!({"prompt_tokens":6,"completion_tokens":5,"total_tokens":11,
        "prompt_tokens_details":{"cached_tokens":2}})
}

fn http_error(status: u16) -> String {
    let body = r#"{"error":{"message":"scripted failure"}}"#;
    format!(
        "HTTP/1.1 {status} Scripted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Serves one reply per connection: an SSE body, or a whole HTTP response.
async fn scripted_endpoint(replies: Vec<String>) -> Result<String, Box<dyn Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    tokio::spawn(async move {
        for reply in replies {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let Ok(read) = socket.read(&mut buffer).await else {
                    return;
                };
                request.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if read == 0 || body.len() >= length {
                    break;
                }
            }
            if reply.starts_with("HTTP/1.1") {
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
                continue;
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    Ok(url)
}

async fn funded(
    pool: &PgPool,
    identity: &AttemptIdentity,
    per_call_max: i64,
    pricing: Option<Value>,
    replies: Vec<String>,
) -> Result<FundedControllerProvider, Box<dyn Error>> {
    let url = scripted_endpoint(replies).await?;
    let client = RigChatProvider::new(&url, "test-key")?.observe_completions("gateway", |_| {});
    Ok(FundedControllerProvider::new(
        Arc::new(client),
        pool.clone(),
        identity.clone(),
        authorization(per_call_max, pricing)?,
        TURN,
        "gateway",
        "model",
        "bill-scope",
    )?)
}

/// Runs one call to its end and returns the first error it met, if any.
async fn call(provider: &FundedControllerProvider) -> Option<String> {
    let body = json!({"model":"model","messages":[{"role":"user","content":"hello"}]});
    let cancel = CancelFlag::default();
    match provider.stream(&body, &cancel).await {
        Err(error) => Some(error.to_string()),
        Ok(AsyncChatReply::Status { .. }) => Some("status".to_owned()),
        Ok(AsyncChatReply::Stream(mut stream)) => {
            let mut failure = None;
            while let Some(item) = stream.next().await {
                if let Err(error) = item {
                    failure.get_or_insert(error.to_string());
                }
            }
            failure
        }
    }
}

/// (work item reserved, work item spent, attempt remaining)
async fn ledger(pool: &PgPool) -> Result<(i64, i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT f.reserved_microusd, f.spent_microusd, r.remaining_microusd \
         FROM factory_work_item_funding f JOIN factory_work_item_funding_reservations r \
         USING (org_id, factory_project_id, work_item_id)",
    )
    .fetch_one(pool)
    .await
}

async fn tickets(pool: &PgPool) -> Result<Vec<(String, Option<i64>, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT status, actual_microusd, unknown_reason \
         FROM factory_work_item_funding_tickets ORDER BY call_number",
    )
    .fetch_all(pool)
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn priced_calls_settle_and_release_the_rest_for_the_next_call() -> TestResult {
    factory_schema::with_factory_pool("spend", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let large = json!({"prompt_tokens":70,"completion_tokens":0,"total_tokens":70,
            "prompt_tokens_details":{"cached_tokens":0}});
        // Two 80 micro-USD reservations never fit in the 100 grant together.
        let provider = funded(
            &pool,
            &identity,
            80,
            Some(unit_pricing()),
            vec![
                completion("model", Some(ten_microusd())),
                completion("model", Some(ten_microusd())),
                completion("model", Some(large)),
            ],
        )
        .await?;
        for expected in [(90, 10, 90), (80, 20, 80), (10, 90, 10)] {
            assert_eq!(call(&provider).await, None);
            assert_eq!(ledger(&pool).await?, expected);
        }
        let refused = call(&provider).await;
        assert!(refused.is_some_and(|error| error.contains("exceeds this attempt")));
        assert_eq!(
            tickets(&pool).await?,
            [10, 10, 70].map(|actual| ("settled".to_owned(), Some(actual), None))
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn an_unreported_cached_count_settles_at_the_higher_input_price() -> TestResult {
    factory_schema::with_factory_pool("cachebound", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let usage = json!({"prompt_tokens":6,"completion_tokens":5,"total_tokens":11});
        let replies = vec![
            completion("model", Some(usage)),
            completion("model", Some(ten_microusd())),
        ];
        let provider = funded(&pool, &identity, 60, Some(unit_pricing()), replies).await?;
        assert_eq!(call(&provider).await, None);
        assert_eq!(ledger(&pool).await?, (GRANT - 11, 11, GRANT - 11));
        assert_eq!(call(&provider).await, None);
        assert_eq!(ledger(&pool).await?, (GRANT - 21, 21, GRANT - 21));
        let settled: Vec<(String, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT status, actual_microusd, settled_reason \
             FROM factory_work_item_funding_tickets ORDER BY call_number",
        )
        .fetch_all(&pool)
        .await?;
        let [
            (bound_status, Some(11), Some(reason)),
            (exact_status, Some(10), None),
        ] = settled.as_slice()
        else {
            panic!("expected a bounded and an exact charge, got {settled:?}");
        };
        assert_eq!(
            (bound_status.as_str(), exact_status.as_str()),
            ("settled", "settled")
        );
        assert!(reason.contains("cached input"), "{reason}");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn charges_that_cannot_be_known_settle_at_the_full_reservation() -> TestResult {
    let over = json!({"prompt_tokens":101,"completion_tokens":0,"total_tokens":101,
        "prompt_tokens_details":{"cached_tokens":0}});
    let hidden_reasoning = json!({"prompt_tokens":10,"completion_tokens":2,"total_tokens":92,
        "prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":80}});
    let truncated = completion("model", None)
        .split("data: [DONE]")
        .next()
        .unwrap_or("")
        .replace("\"stop\"", "null");
    for (name, pricing, reply, reason) in [
        (
            "no pricing",
            None,
            completion("model", Some(ten_microusd())),
            "no pricing",
        ),
        (
            "no usage",
            Some(unit_pricing()),
            completion("model", None),
            "not reported",
        ),
        (
            "reasoning outside output",
            Some(unit_pricing()),
            completion("model", Some(hidden_reasoning)),
            "input plus output",
        ),
        (
            "other model",
            Some(unit_pricing()),
            completion("model-2026", Some(ten_microusd())),
            "model-2026",
        ),
        (
            "over reservation",
            Some(unit_pricing()),
            completion("model", Some(over)),
            "exceeds the reservation",
        ),
        (
            "interrupted",
            Some(unit_pricing()),
            truncated,
            "interrupted",
        ),
    ] {
        factory_schema::with_factory_pool("held", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            let provider = funded(&pool, &identity, GRANT, pricing, vec![reply]).await?;
            let failure = call(&provider).await;
            assert_eq!(
                failure.is_some(),
                name == "interrupted",
                "{name}: {failure:?}"
            );
            let stored: Vec<(String, Option<i64>, String)> = sqlx::query_as(
                "SELECT status, actual_microusd, COALESCE(settled_reason, unknown_reason) \
                 FROM factory_work_item_funding_tickets",
            )
            .fetch_all(&pool)
            .await?;
            let [(status, actual, stored_reason)] = stored.as_slice() else {
                panic!("{name}: expected one ticket, got {stored:?}");
            };
            assert_eq!((status.as_str(), *actual), ("settled", Some(100)), "{name}");
            assert!(stored_reason.contains(reason), "{name}: {stored_reason}");
            assert_eq!(
                stored_reason.contains("estimate"),
                name != "over reservation"
            );
            let overrun: Vec<i64> = overruns(&pool, 10)
                .await?
                .iter()
                .map(|overrun| overrun.true_microusd)
                .collect();
            let expected: &[i64] = if name == "over reservation" {
                &[101]
            } else {
                &[]
            };
            assert_eq!(overrun, expected, "{name}");
            assert_eq!(ledger(&pool).await?, (0, 100, 0), "{name}");
            let refused = call(&provider).await;
            assert!(
                refused.is_some_and(|error| error.contains("exceeds this attempt")),
                "{name}"
            );
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_failed_reply_settles_only_when_its_usage_is_complete() -> TestResult {
    factory_schema::with_factory_pool("fail", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let refused =
            completion("model", Some(ten_microusd())).replace("\"stop\"", "\"content_filter\"");
        let provider = funded(
            &pool,
            &identity,
            80,
            Some(unit_pricing()),
            vec![refused, completion("model", Some(ten_microusd()))],
        )
        .await?;
        assert!(
            call(&provider)
                .await
                .is_some_and(|error| error.contains("refused"))
        );
        assert_eq!(
            ledger(&pool).await?,
            (90, 10, 90),
            "a refused reply is still billed"
        );

        let body = json!({"model":"model","messages":[{"role":"user","content":"hello"}]});
        let cancel = CancelFlag::default();
        let AsyncChatReply::Stream(mut stream) = provider.stream(&body, &cancel).await? else {
            panic!("expected a stream");
        };
        assert!(stream.next().await.is_some_and(|item| item.is_ok()));
        drop(stream);
        for _ in 0..100 {
            if tickets(&pool)
                .await?
                .iter()
                .all(|(status, ..)| status != "held")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let stored = tickets(&pool).await?;
        assert_eq!(
            stored.last().map(|(status, ..)| status.as_str()),
            Some("settled")
        );
        assert_eq!(ledger(&pool).await?, (10, 90, 10));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn operator_listed_reported_model_settles_at_the_entry_price() -> TestResult {
    // "*" is for a router that reports whichever model it picked.
    for listed in ["model-2026", "*"] {
        factory_schema::with_factory_pool("alias", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            let mut pricing = unit_pricing();
            pricing["reportedModels"] = json!([listed]);
            let reply = completion("model-2026", Some(ten_microusd()));
            let provider = funded(&pool, &identity, GRANT, Some(pricing), vec![reply]).await?;
            assert_eq!(call(&provider).await, None);
            assert_eq!(ledger(&pool).await?, (90, 10, 90));
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn dead_lease_tickets_become_unknown_and_live_ones_are_untouched() -> TestResult {
    for (name, death) in [
        (
            "lease expired",
            "lease_expires_at = now() - interval '1 second'",
        ),
        (
            "reclaimed",
            "lease_owner = 'next-owner', claim_generation = 8",
        ),
        (
            "start ended",
            "status = 'failed', lease_owner = NULL, lease_expires_at = NULL",
        ),
    ] {
        factory_schema::with_factory_pool("crash", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            let reserve =
                |amount| reserve_next_call(&pool, &identity, amount, "gateway", "model", "s");
            let settled = reserve(10).await?;
            settle_call(&pool, &settled.ticket_id, 4).await?;
            let first = reserve(40).await?;
            reserve(30).await?;

            assert_eq!(
                hold_dead_lease_tickets(&pool, 10).await?,
                0,
                "{name}: lease is live"
            );
            let live = unsettled_tickets(&pool, 10).await?;
            assert!(
                live.iter()
                    .all(|ticket| ticket.status == "held" && ticket.lease_live)
            );

            sqlx::query(&format!("UPDATE factory_pending_starts SET {death}"))
                .execute(&pool)
                .await?;
            assert_eq!(
                hold_dead_lease_tickets(&pool, 1).await?,
                1,
                "{name}: batch is bounded"
            );
            assert_eq!(hold_dead_lease_tickets(&pool, 10).await?, 1, "{name}");
            assert_eq!(
                hold_dead_lease_tickets(&pool, 10).await?,
                0,
                "{name}: repeat is a no-op"
            );
            let dead = unsettled_tickets(&pool, 10).await?;
            assert_eq!(dead.len(), 2, "{name}");
            assert!(dead.iter().all(|ticket| {
                ticket.status == "unknown"
                    && !ticket.lease_live
                    && ticket
                        .unknown_reason
                        .as_deref()
                        .is_some_and(|why| why.contains("lease ended"))
            }));
            assert_eq!(
                ledger(&pool).await?,
                (96, 4, 26),
                "{name}: nothing was settled or released"
            );

            // The call's own late result still settles its ticket, once.
            settle_call(&pool, &first.ticket_id, 5).await?;
            settle_call(&pool, &first.ticket_id, 5).await?;
            assert_eq!(ledger(&pool).await?, (91, 9, 61), "{name}");
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn operator_settles_an_unknown_charge_once_and_unblocks_the_attempt() -> TestResult {
    factory_schema::with_factory_pool("oper", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let provider = funded(&pool, &identity, 80, Some(unit_pricing()), vec![
            completion("model", Some(ten_microusd())),
        ])
        .await?;
        let ticket = reserve_next_call(&pool, &identity, 80, "gateway", "model", "s").await?;
        mark_unknown(&pool, &ticket.ticket_id).await?;
        assert!(call(&provider).await.is_some(), "the unknown charge blocks the next call");
        let [ticket] = &unsettled_tickets(&pool, 10).await?[..] else {
            panic!("expected one unsettled ticket");
        };
        let id = ticket.ticket_id.as_str();

        assert!(matches!(
            reconcile_ticket(&pool, id, 81, None, "uid:0", "invoice").await,
            Err(FundingError::ChargeAboveReservation { actual_microusd: 81, reserved_microusd: 80 })
        ));
        for (actor, reason) in [("uid:0", " "), ("", "invoice"), ("uid:0", "two\nlines")] {
            assert!(matches!(
                reconcile_ticket(&pool, id, 12, None, actor, reason).await,
                Err(FundingError::InvalidOperatorText)
            ));
        }
        for missing in ["not-a-uuid", "00000000-0000-4000-8000-0000000000ff"] {
            assert!(matches!(
                reconcile_ticket(&pool, missing, 12, None, "uid:0", "invoice").await,
                Err(FundingError::MissingTicket)
            ));
        }
        assert_eq!(ledger(&pool).await?, (100, 0, 20), "refusals change nothing");

        let settled = reconcile_ticket(&pool, id, 12, None, "uid:0", "invoice").await?;
        assert_eq!(settled.settlement.refunded_microusd, 68);
        assert!(!settled.already_settled);
        assert_eq!(ledger(&pool).await?, (88, 12, 88));
        let repeated = reconcile_ticket(&pool, id, 12, None, "uid:0", "again").await?;
        assert!(repeated.already_settled);
        assert_eq!(repeated.settlement, settled.settlement);
        assert!(matches!(
            reconcile_ticket(&pool, id, 13, None, "uid:0", "invoice").await,
            Err(FundingError::SettlementConflict)
        ));
        assert_eq!(ledger(&pool).await?, (88, 12, 88));

        let audit: Vec<(String, i64, i64, String, String, String)> = sqlx::query_as(
            "SELECT ticket_id::text, reserved_microusd, actual_microusd, previous_status, actor, reason \
             FROM factory_work_item_funding_reconciliations WHERE created_at <= clock_timestamp()",
        )
        .fetch_all(&pool)
        .await?;
        let row = (id.to_owned(), 80, 12, "unknown".into(), "uid:0".into(), "invoice".into());
        assert_eq!(audit, [row]);
        for change in [
            "UPDATE factory_work_item_funding_reconciliations SET reason = 'x'",
            "DELETE FROM factory_work_item_funding_reconciliations",
            "TRUNCATE factory_work_item_funding_reconciliations",
        ] {
            let refused = sqlx::query(change).execute(&pool).await;
            assert!(refused.is_err_and(|error| error.to_string().contains("append-only")), "{change}");
        }

        assert_eq!(call(&provider).await, None);
        assert_eq!(ledger(&pool).await?, (78, 22, 78));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn operator_cannot_settle_a_call_that_may_still_be_running() -> TestResult {
    factory_schema::with_factory_pool("opliv", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let ticket = reserve_next_call(&pool, &identity, 40, "gateway", "model", "s").await?;
        assert!(matches!(
            reconcile_ticket(&pool, &ticket.ticket_id, 1, None, "uid:0", "invoice").await,
            Err(FundingError::CallInProgress)
        ));
        sqlx::query(
            "UPDATE factory_pending_starts SET lease_expires_at = now() - interval '1 second'",
        )
        .execute(&pool)
        .await?;
        let settled =
            reconcile_ticket(&pool, &ticket.ticket_id, 1, None, "uid:0", "invoice").await?;
        assert_eq!(settled.settlement.refunded_microusd, 39);
        Ok(())
    })
    .await
}

/// Leases the start under a real worker token, which ending an attempt needs.
async fn setup_leased(pool: &PgPool) -> Result<AttemptIdentity, Box<dyn Error>> {
    let mut identity = setup(pool, 1, GRANT).await?;
    identity.lease_owner = "worker:1:7:00000000-0000-4000-8000-00000000abcd".into();
    sqlx::query("UPDATE factory_pending_starts SET lease_owner = $1")
        .bind(&identity.lease_owner)
        .execute(pool)
        .await?;
    reserve_initial_attempt(pool, &identity, GRANT).await?;
    Ok(identity)
}

fn lease(identity: &AttemptIdentity) -> LeaseIdentity<'_> {
    LeaseIdentity {
        id: &identity.pending_start_id,
        org_id: ORG,
        factory_project_id: PROJECT,
        owner_id: &identity.lease_owner,
    }
}

fn failure(terminal: bool) -> PendingStartFailure<'static> {
    PendingStartFailure {
        terminal,
        available_at_ms: 0,
        failure_code: "code",
        last_error: "error",
        now_ms: 0,
    }
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_rejected_request_costs_nothing_and_a_server_error_the_full_reservation() -> TestResult {
    for status in [400_u16, 401, 404, 429, 500, 503] {
        factory_schema::with_factory_pool("http", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            // Unpriced: a rejection needs no price.
            let provider = funded(&pool, &identity, 80, None, vec![http_error(status)]).await?;
            assert!(call(&provider).await.is_some(), "{status}");
            let (state, actual, settled_reason): (String, Option<i64>, Option<String>) = sqlx::query_as(
                "SELECT status, actual_microusd, settled_reason FROM factory_work_item_funding_tickets",
            )
            .fetch_one(&pool)
            .await?;
            if status < 500 {
                assert_eq!((state.as_str(), actual), ("settled", Some(0)), "{status}");
                assert!(settled_reason.is_some_and(|why| why.contains(&status.to_string())));
                assert_eq!(ledger(&pool).await?, (100, 0, 100), "{status}");
            } else {
                assert_eq!((state.as_str(), actual), ("settled", Some(80)), "{status}");
                assert!(settled_reason.is_some_and(|why| why.contains("estimate")));
                assert_eq!(ledger(&pool).await?, (20, 80, 20), "{status}");
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_call_cancelled_before_it_is_sent_costs_nothing() -> TestResult {
    factory_schema::with_factory_pool("unsnt", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let provider = funded(&pool, &identity, 80, None, vec![]).await?;
        let cancel = CancelFlag::default();
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let body = json!({"model":"model","messages":[{"role":"user","content":"hello"}]});
        let AsyncChatReply::Stream(mut stream) = provider.stream(&body, &cancel).await? else {
            panic!("expected a stream");
        };
        assert!(stream.next().await.is_none());
        assert_eq!(ledger(&pool).await?, (100, 0, 100));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_late_result_and_an_operator_never_both_settle() -> TestResult {
    factory_schema::with_factory_pool("race", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_leased(&pool).await?;
        let mut spent = 0;
        for _ in 0..20 {
            let ticket = reserve_next_call(&pool, &identity, 5, "gateway", "model", "s").await?;
            mark_unknown(&pool, &ticket.ticket_id).await?;
            let (late, operator) = tokio::join!(
                settle_call(&pool, &ticket.ticket_id, 1),
                reconcile_ticket(&pool, &ticket.ticket_id, 2, None, "uid:0", "invoice"),
            );
            spent += match (late, operator) {
                (Ok(_), Err(FundingError::SettlementConflict)) => 1,
                (Err(FundingError::SettlementConflict), Ok(_)) => 2,
                other => panic!("exactly one settlement must win: {other:?}"),
            };
            assert_eq!(ledger(&pool).await?, (100 - spent, spent, 100 - spent));
        }
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn an_overrun_charges_the_reservation_and_records_the_true_cost() -> TestResult {
    factory_schema::with_factory_pool("overr", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_leased(&pool).await?;
        let ticket = reserve_next_call(&pool, &identity, 40, "gateway", "model", "s").await?;
        mark_unknown(&pool, &ticket.ticket_id).await?;
        let id = ticket.ticket_id.as_str();
        for (charge, cost) in [(39, 90), (40, 40), (40, 0)] {
            assert!(matches!(
                reconcile_ticket(&pool, id, charge, Some(cost), "uid:0", "invoice").await,
                Err(FundingError::InvalidOverrun)
            ));
        }
        assert!(overruns(&pool, 10).await?.is_empty());
        for already_settled in [false, true] {
            let result = reconcile_ticket(&pool, id, 40, Some(90), "uid:0", "invoice").await?;
            assert_eq!(result.already_settled, already_settled);
        }
        assert!(matches!(
            reconcile_ticket(&pool, id, 40, Some(91), "uid:0", "invoice").await,
            Err(FundingError::SettlementConflict)
        ));
        assert_eq!(ledger(&pool).await?, (60, 40, 60));
        let [overrun] = &overruns(&pool, 10).await?[..] else {
            panic!("expected one overrun");
        };
        assert_eq!(
            (
                overrun.ticket_id.as_str(),
                overrun.charged_microusd,
                overrun.true_microusd
            ),
            (id, 40, 90)
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn ending_an_attempt_returns_only_its_unused_grant_and_only_once() -> TestResult {
    for ending in ["complete", "fail", "claim complete", "claim fail"] {
        factory_schema::with_factory_pool("ended", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup_leased(&pool).await?;
            let reserve =
                |amount| reserve_next_call(&pool, &identity, amount, "gateway", "model", "s");
            let settled = reserve(10).await?;
            settle_call(&pool, &settled.ticket_id, 4).await?;
            let held = reserve(20).await?;
            let unknown = reserve(30).await?;
            mark_unknown(&pool, &unknown.ticket_id).await?;
            assert_eq!(ledger(&pool).await?, (96, 4, 46));

            // Ends the attempt twice, as a worker that lost the reply would.
            for expected in [true, false] {
                let ended = match ending {
                    "complete" => complete_pending_start(&pool, lease(&identity), 0)
                        .await?
                        .is_some(),
                    "fail" => fail_pending_start(&pool, lease(&identity), failure(true))
                        .await?
                        .is_some(),
                    claim => {
                        let update = if claim == "claim complete" {
                            PendingClaimUpdate::Complete
                        } else {
                            PendingClaimUpdate::Fail {
                                terminal: true,
                                retry_at_ms: 0,
                                run_attempt: 1,
                                failure_code: "code",
                                last_error: "error",
                            }
                        };
                        let binding: String =
                            sqlx::query_scalar("SELECT binding_id FROM factory_pending_starts")
                                .fetch_one(&pool)
                                .await?;
                        if expected {
                            // A crash before the commit ends nothing and returns nothing.
                            let mut lost = pool.begin().await?;
                            assert!(
                                update_pending_claim(
                                    &mut lost,
                                    lease(&identity),
                                    &binding,
                                    1,
                                    update
                                )
                                .await?
                            );
                            lost.rollback().await?;
                            assert_eq!(ledger(&pool).await?, (96, 4, 46), "{ending}");
                        }
                        let mut tx = pool.begin().await?;
                        let ended =
                            update_pending_claim(&mut tx, lease(&identity), &binding, 1, update)
                                .await?;
                        tx.commit().await?;
                        ended
                    }
                };
                assert_eq!(ended, expected, "{ending}");
                assert_eq!(
                    ledger(&pool).await?,
                    (50, 4, 0),
                    "{ending}: 20 held and 30 unknown remain"
                );
            }

            // The held call's late result, then the operator, settle what is left.
            settle_call(&pool, &held.ticket_id, 5).await?;
            settle_call(&pool, &held.ticket_id, 5).await?;
            assert_eq!(ledger(&pool).await?, (30, 9, 0), "{ending}");
            for already_settled in [false, true] {
                let result =
                    reconcile_ticket(&pool, &unknown.ticket_id, 12, None, "uid:0", "invoice")
                        .await?;
                assert_eq!(result.already_settled, already_settled);
                assert_eq!(result.settlement.refunded_microusd, 18);
                assert_eq!(ledger(&pool).await?, (0, 21, 0), "{ending}");
            }
            assert!(matches!(
                settle_call(&pool, &unknown.ticket_id, 13).await,
                Err(FundingError::SettlementConflict)
            ));
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_retried_attempt_keeps_its_grant() -> TestResult {
    factory_schema::with_factory_pool("retry", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_leased(&pool).await?;
        assert!(
            fail_pending_start(&pool, lease(&identity), failure(false))
                .await?
                .is_some()
        );
        assert_eq!(release_ended_attempts(&pool, 10).await?, 0);
        assert_eq!(ledger(&pool).await?, (100, 0, 100));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn grants_of_attempts_that_ended_before_the_upgrade_are_swept_once() -> TestResult {
    factory_schema::with_factory_pool("sweep", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup_leased(&pool).await?;
        reserve_next_call(&pool, &identity, 30, "gateway", "model", "s").await?;
        sqlx::query("UPDATE factory_pending_starts SET status = 'sent', lease_owner = NULL, lease_expires_at = NULL")
            .execute(&pool)
            .await?;
        assert_eq!(release_ended_attempts(&pool, 10).await?, 1);
        assert_eq!(ledger(&pool).await?, (30, 0, 0));
        assert_eq!(release_ended_attempts(&pool, 10).await?, 0);
        assert_eq!(ledger(&pool).await?, (30, 0, 0));
        Ok(())
    })
    .await
}

/// Claims the failed start again, as the dispatcher does for attempt `ordinal`.
async fn claim_again(
    pool: &PgPool,
    stored: &AttemptIdentity,
    ordinal: i64,
) -> Result<AttemptIdentity, sqlx::Error> {
    let claimed = AttemptIdentity {
        lease_owner: format!(
            "worker:{ordinal}:{}:00000000-0000-4000-8000-00000000abcd",
            stored.claim_generation + 1
        ),
        claim_generation: stored.claim_generation + 1,
        ..stored.clone()
    };
    sqlx::query(
        "UPDATE factory_pending_starts SET status = 'leased', attempts = $1, lease_owner = $2, \
         claim_generation = $3, lease_expires_at = now() + interval '1 minute'",
    )
    .bind(i32::try_from(ordinal).unwrap_or(i32::MAX))
    .bind(&claimed.lease_owner)
    .bind(claimed.claim_generation)
    .execute(pool)
    .await?;
    Ok(claimed)
}

async fn fund(
    pool: &PgPool,
    stored: &AttemptIdentity,
    ordinal: i64,
    cap: u32,
    amount: i64,
) -> Result<AttemptIdentity, FundingError> {
    let mut tx = pool.begin().await?;
    let funded = fund_attempt_in(&mut tx, stored, ordinal, cap, amount, None).await?;
    tx.commit().await?;
    Ok(funded)
}

async fn work_item(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_retry_gets_its_own_grant_and_ends_the_attempt_before_it() -> TestResult {
    factory_schema::with_factory_pool("ownretry", |pool, _| async move {
        schema_setup(&pool).await?;
        sqlx::query("ALTER TABLE factory_pending_starts ADD COLUMN IF NOT EXISTS attempts integer")
            .execute(&pool)
            .await?;
        let first = setup_leased(&pool).await?;
        reserve_next_call(&pool, &first, 30, "gateway", "model", "s").await?;
        // Claimed again: the same attempt keeps its grant, whatever it is offered.
        let again = claim_again(&pool, &first, 1).await?;
        assert_eq!(fund(&pool, &again, 1, 3, 100).await?, again);
        assert_eq!(work_item(&pool).await?, (100, 0));

        // The rest of the limit does not cover a second full grant beside the unknown call.
        let retry = claim_again(&pool, &again, 2).await?;
        assert!(matches!(
            fund(&pool, &retry, 2, 3, 100).await,
            Err(FundingError::InsufficientFunds {
                available_microusd: 70,
                ..
            })
        ));
        assert!(matches!(
            fund(&pool, &retry, 2, 1, 70).await,
            Err(FundingError::GenerationCapReached { cap: 1 })
        ));
        assert_eq!(
            work_item(&pool).await?,
            (100, 0),
            "a refusal changes nothing"
        );

        let second = fund(&pool, &retry, 2, 3, 70).await?;
        assert_eq!(
            (second.work_item_generation, second.attempt_ordinal),
            (2, 2)
        );
        assert_eq!(work_item(&pool).await?, (100, 0));
        // Only one attempt can spend: neither the old lease nor the old attempt under the new one.
        for stale in [&first, &again, &retry] {
            assert!(matches!(
                reserve_next_call(&pool, stale, 1, "gateway", "model", "s").await,
                Err(FundingError::LeaseConflict)
            ));
        }
        assert!(matches!(
            fund(&pool, &retry, 2, 3, 70).await,
            Err(FundingError::LeaseConflict)
        ));

        // The second attempt died before any provider call, so the third is no new generation.
        let third = claim_again(&pool, &second, 3).await?;
        let third = fund(&pool, &third, 3, 2, 70).await?;
        assert_eq!((third.work_item_generation, third.attempt_ordinal), (2, 3));
        assert_eq!(work_item(&pool).await?, (100, 0));
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_work_item_funding_reservations WHERE status = 'reserved'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(live, 1);
        Ok(())
    })
    .await
}

fn routed(requests: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-ai-deals-requests: {requests}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn interrupted() -> String {
    let whole = completion("other", None).replace("\"stop\"", "null");
    whole.split("data: [DONE]").next().unwrap_or("").to_owned()
}

fn record(status: u16, body: Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 {status} Scripted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn settled_at(id: &str, cost: i64) -> String {
    record(
        200,
        json!({"request_id":id,"settlement_group":"settled","buyer_cost_micro":cost}),
    )
}

fn pending(id: &str) -> String {
    record(
        200,
        json!({"request_id":id,"settlement_group":"pending","buyer_cost_micro":0}),
    )
}

async fn costs(replies: Vec<String>) -> Result<RequestCosts, Box<dyn Error>> {
    let url = scripted_endpoint(replies).await?;
    let provider = RigChatProvider::new(&url, "test-key")?;
    Ok(provider.request_costs().ok_or("chat costs can be read")?)
}

async fn requests(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT provider_requests FROM factory_work_item_funding_tickets")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_reported_charge_settles_exactly_whatever_the_policy_price() -> TestResult {
    let mut usage = ten_microusd();
    usage["buyer_cost_micro"] = json!(7);
    let body = completion("model-2026", Some(usage));
    for (name, pricing, reply, spent, stored) in [
        ("no router", Some(unit_pricing()), body.clone(), 7, None),
        ("no pricing", None, routed("b", &body), 7, Some("b=7")),
        (
            "earlier attempts are charged too",
            Some(unit_pricing()),
            routed("a!=3,local=0,b", &body),
            10,
            Some("a!=3,local=0,b=7"),
        ),
    ] {
        factory_schema::with_factory_pool("exact", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            let provider = funded(&pool, &identity, 80, pricing, vec![reply]).await?;
            assert_eq!(call(&provider).await, None, "{name}");
            let expected = (GRANT - spent, spent, GRANT - spent);
            assert_eq!(ledger(&pool).await?, expected, "{name}");
            assert_eq!(requests(&pool).await?.as_deref(), stored, "{name}");
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn an_interrupted_call_settles_at_its_real_cost_or_waits_for_it() -> TestResult {
    let over =
        json!({"prompt_tokens":1,"completion_tokens":1,"total_tokens":2,"buyer_cost_micro":81});
    for (name, replies, outcome) in [
        (
            "settled",
            vec![routed("r", &interrupted()), settled_at("r", 6)],
            Ok(6),
        ),
        (
            "not charged",
            vec![
                routed("r", &interrupted()),
                record(
                    200,
                    json!({"request_id":"r","settlement_group":"not_charged"}),
                ),
            ],
            Ok(0),
        ),
        (
            "both attempts",
            vec![
                routed("a!,r", &interrupted()),
                settled_at("a", 2),
                settled_at("r", 6),
            ],
            Ok(8),
        ),
        (
            "pending",
            vec![routed("r", &interrupted()), pending("r")],
            Err("not settled"),
        ),
        (
            "no record of a refused request",
            vec![routed("r!", &interrupted()), record(404, json!({}))],
            Ok(0),
        ),
        (
            "no record",
            vec![routed("r", &interrupted()), record(404, json!({}))],
            Err("no record"),
        ),
        (
            "another request",
            vec![routed("r", &interrupted()), settled_at("q", 6)],
            Err("another request"),
        ),
        (
            "no cost in the record",
            vec![
                routed("r", &interrupted()),
                record(200, json!({"request_id":"r","settlement_group":"settled"})),
            ],
            Err("no final charge"),
        ),
        (
            "lookup fails",
            vec![routed("r", &interrupted()), record(500, json!({}))],
            Err("500"),
        ),
        ("never named", vec![routed("?,r=6", &interrupted())], Ok(80)),
        (
            "looked up over the reservation",
            vec![routed("r", &interrupted()), settled_at("r", 81)],
            Ok(80),
        ),
        (
            "reported over the reservation",
            vec![routed("r", &completion("model", Some(over)))],
            Ok(80),
        ),
    ] {
        factory_schema::with_factory_pool("lookup", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            let provider = funded(&pool, &identity, 80, Some(unit_pricing()), replies).await?;
            call(&provider).await;
            let stored = tickets(&pool).await?;
            let [(status, actual, reason)] = stored.as_slice() else {
                panic!("{name}: expected one ticket, got {stored:?}");
            };
            match outcome {
                Ok(cost) => {
                    let over: Vec<_> = overruns(&pool, 10)
                        .await?
                        .iter()
                        .map(|overrun| (overrun.charged_microusd, overrun.true_microusd))
                        .collect();
                    let expected: &[(i64, i64)] = if name.contains("over the") {
                        &[(80, 81)]
                    } else {
                        &[]
                    };
                    assert_eq!(over, expected, "{name}");
                    assert_eq!(
                        (status.as_str(), *actual),
                        ("settled", Some(cost)),
                        "{name}: {reason:?}"
                    );
                    assert_eq!(
                        ledger(&pool).await?,
                        (100 - cost, cost, 100 - cost),
                        "{name}"
                    );
                }
                Err(why) => {
                    assert_eq!((status.as_str(), *actual), ("unknown", None), "{name}");
                    let reason = reason.as_deref().unwrap_or_default();
                    assert!(reason.contains(why), "{name}: {reason}");
                    assert_eq!(ledger(&pool).await?, (100, 0, 20), "{name}");
                    let refused = call(&provider).await.unwrap_or_default();
                    assert!(
                        refused.contains("exceeds this attempt"),
                        "{name}: {refused}"
                    );
                }
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_later_pass_settles_a_call_once_the_provider_has() -> TestResult {
    factory_schema::with_factory_pool("later", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let replies = vec![routed("a!=2,r", &interrupted()), pending("r")];
        let provider = funded(&pool, &identity, 80, None, replies).await?;
        call(&provider).await;
        assert_eq!(ledger(&pool).await?, (100, 0, 20));

        let costs = costs(vec![pending("r"), settled_at("r", 6)]).await?;
        assert_eq!(settle_unpriced_calls(&pool, Some(&costs)).await?, 0);
        assert_eq!(ledger(&pool).await?, (100, 0, 20));
        assert_eq!(settle_unpriced_calls(&pool, Some(&costs)).await?, 0);
        sqlx::query("UPDATE factory_work_item_funding_tickets SET cost_checked_at = now() - interval '2 minutes'")
            .execute(&pool)
            .await?;
        assert_eq!(settle_unpriced_calls(&pool, Some(&costs)).await?, 1);
        assert_eq!(ledger(&pool).await?, (92, 8, 92));
        assert_eq!(requests(&pool).await?.as_deref(), Some("a!=2,r=6"));
        assert_eq!(settle_unpriced_calls(&pool, Some(&costs)).await?, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_call_cut_off_by_a_crash_is_priced_from_its_saved_requests() -> TestResult {
    factory_schema::with_factory_pool("crashcost", |pool, _| async move {
        schema_setup(&pool).await?;
        let identity = setup(&pool, 1, GRANT).await?;
        reserve_initial_attempt(&pool, &identity, GRANT).await?;
        let replies = vec![routed("r", &completion("model", None))];
        let provider = funded(&pool, &identity, 80, None, replies).await?;
        let body = json!({"model":"model","messages":[{"role":"user","content":"hello"}]});
        let AsyncChatReply::Stream(mut stream) =
            provider.stream(&body, &CancelFlag::default()).await?
        else {
            panic!("expected a stream");
        };
        assert!(stream.next().await.is_some_and(|item| item.is_ok()));
        for _ in 0..100 {
            if requests(&pool).await?.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(requests(&pool).await?.as_deref(), Some("r"));
        std::mem::forget(stream);

        let costs = costs(vec![settled_at("r", 6)]).await?;
        assert_eq!(
            settle_unpriced_calls(&pool, Some(&costs)).await?,
            0,
            "the call still runs"
        );
        sqlx::query(
            "UPDATE factory_pending_starts SET lease_expires_at = now() - interval '1 second'",
        )
        .execute(&pool)
        .await?;
        assert_eq!(hold_dead_lease_tickets(&pool, 10).await?, 1);
        assert_eq!(settle_unpriced_calls(&pool, Some(&costs)).await?, 1);
        assert_eq!(ledger(&pool).await?, (94, 6, 94));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_charge_still_unknown_after_ten_minutes_settles_at_the_reservation() -> TestResult {
    for (name, saved, replies, actual, estimated) in [
        ("still pending", Some("r"), vec![pending("r")], 40, true),
        (
            "just settled",
            Some("r"),
            vec![settled_at("r", 6)],
            6,
            false,
        ),
        ("no saved requests", None, vec![], 40, true),
    ] {
        factory_schema::with_factory_pool("overdue", |pool, _| async move {
            schema_setup(&pool).await?;
            let identity = setup(&pool, 1, GRANT).await?;
            reserve_initial_attempt(&pool, &identity, GRANT).await?;
            let ticket = reserve_next_call(&pool, &identity, 40, "gateway", "model", "s").await?;
            mark_unknown(&pool, &ticket.ticket_id).await?;
            if saved.is_none() {
                assert_eq!(settle_unpriced_calls(&pool, None).await?, 0, "{name}");
            }
            sqlx::query(
                "UPDATE factory_work_item_funding_tickets SET provider_requests = $1, \
                 unknown_at = unknown_at - interval '11 minutes'",
            )
            .bind(saved)
            .execute(&pool)
            .await?;
            let costs = match saved {
                Some(_) => Some(costs(replies).await?),
                None => None,
            };
            assert_eq!(
                settle_unpriced_calls(&pool, costs.as_ref()).await?,
                1,
                "{name}"
            );
            assert_eq!(
                ledger(&pool).await?,
                (100 - actual, actual, 100 - actual),
                "{name}"
            );
            let reason: String =
                sqlx::query_scalar("SELECT settled_reason FROM factory_work_item_funding_tickets")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(reason.contains("estimate"), estimated, "{name}: {reason}");
            Ok(())
        })
        .await?;
    }
    Ok(())
}
