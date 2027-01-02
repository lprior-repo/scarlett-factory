use super::*;
use ai_deals_core::{
    book::{Market, Speeds},
    domain::{ModelId, Score},
};
use anyhow::Context;
use futures_util::{poll, stream};
use std::sync::atomic::Ordering;

#[derive(Clone, Default)]
struct Counted(Arc<AtomicU64>);

impl Upstream for Counted {
    async fn send(&self, _: plan::Outbound<'_>) -> Result<Reply, Cause> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(Reply {
            status: StatusCode::OK,
            retry_after: None,
            content_type: None,
            seller: None,
            truncated: None,
            request_id: None,
            stream: stream::iter([Ok(Bytes::from_static(
                br#"{"choices":[{"message":{"content":"ok"}}]}"#,
            ))])
            .boxed(),
        })
    }
}

fn fixture() -> anyhow::Result<Shell<Counted>> {
    let hub = new_hub_limited(
        reqwest::Client::new(),
        Counted::default(),
        true,
        Limits::default(),
    )?;
    let at = hub.at();
    let offer = serde_json::from_value(serde_json::json!({
        "provider_id":"a", "healthy":true, "available":true, "pricing_mode":"per_token",
        "effective_input_per_1m":100, "effective_output_per_1m":1000,
        "direct_input_per_1m":100000, "direct_output_per_1m":500000
    }))?;
    let market = Market::new(
        ModelId::try_from("model")?,
        Score::try_from(55.0)?,
        at,
        &[offer],
        &Speeds::new(),
        at,
    )
    .context("fresh market")?;
    hub.apply(Input::Books(Heartbeat::new(
        at,
        Score::try_from(24.0)?,
        vec![market],
    )));
    hub.ready.cancel();
    hub.with(|l| l.feedback.limited(Some(Duration::from_secs(5)), 429));
    Ok(Shell {
        uploads: ingress::uploads_with(&hub.limits),
        redactor: Redactor::from_env(scarlett_scrub::Policy::Secrets)?,
        hub,
        tuning: Arc::new(Tuning {
            no_local: true,
            ..Tuning::default()
        }),
    })
}

fn grant(hub: &Hub<Counted>) {
    hub.with(|l| {
        assert!(l.core.grant_cloud(hub.at(), &mut l.effects));
        l.flush();
    });
}

async fn request(shell: &Shell<Counted>) -> anyhow::Result<Response> {
    request_with(shell, br#"{"model":"auto","messages":[{"role":"user","content":"hi"}]}"#, Some("a"), true).await
}

async fn request_with(shell: &Shell<Counted>, raw: &[u8], sellers: Option<&str>, gateway: bool) -> anyhow::Result<Response> {
    let body = Request::parse(raw)?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer test"),
    );
    if let Some(sellers) = sellers {
        headers.insert("x-scarlett-approved-sellers", HeaderValue::from_str(sellers)?);
    }
    if gateway {
        headers.insert("x-scarlett-approved-gateway", HeaderValue::from_str(&shell.tuning.surplus)?);
    }
    let active = shell.hub.drain.enter()?;
    Ok(execute(
        shell,
        Lease {
            hub: Arc::clone(&shell.hub),
            id: RequestId::new(1),
            _active: active,
            deadline: Instant::now() + REQUEST_LIMIT,
        },
        None,
        &headers,
        &body,
        raw.len(),
        &mut ai_deals_core::receipt::Receipt::default(),
    )
    .await)
}

#[tokio::test(start_paused = true)]
async fn cloud_disclosure_requires_destination_approval_and_no_remote_state() -> anyhow::Result<()> {
    let normal = br#"{"model":"auto","messages":[{"role":"user","content":"hi"}]}"#;
    let stateful = br#"{"model":"auto","messages":[{"role":"user","content":"hi"}],"previous_response_id":"remote"}"#;
    for (raw, sellers, gateway, expected) in [
        (normal.as_slice(), None, true, StatusCode::FORBIDDEN),
        (normal.as_slice(), Some("other"), true, StatusCode::FORBIDDEN),
        (normal.as_slice(), Some("a"), false, StatusCode::FORBIDDEN),
        (stateful.as_slice(), Some("a"), true, StatusCode::FORBIDDEN),
        (normal.as_slice(), Some("a"), true, StatusCode::OK),
    ] {
        let shell = fixture()?;
        tokio::time::advance(Duration::from_secs(10)).await;
        let mut response = std::pin::pin!(request_with(&shell, raw, sellers, gateway));
        assert!(poll!(&mut response).is_pending());
        grant(&shell.hub);
        assert_eq!(response.await?.status(), expected);
        assert_eq!(shell.hub.upstream.0.load(Ordering::Relaxed), u64::from(expected == StatusCode::OK));
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn revoked_grants_do_not_consume_send_attempts() -> anyhow::Result<()> {
    let shell = fixture()?;
    let mut response = std::pin::pin!(request(&shell));
    assert!(poll!(&mut response).is_pending());
    for _ in 0..32 {
        grant(&shell.hub);
        assert!(poll!(&mut response).is_pending());
    }
    assert_eq!(shell.hub.upstream.0.load(Ordering::Relaxed), 0);
    tokio::time::advance(Duration::from_secs(10)).await;
    grant(&shell.hub);
    assert_eq!(response.await?.status(), StatusCode::OK);
    let status = shell.hub.snapshot(shell.hub.at()).router;
    assert_eq!(shell.hub.upstream.0.load(Ordering::Relaxed), 1);
    assert_eq!(
        (
            status.ledger.cloud,
            status.ledger.failovers,
            status.inflight
        ),
        (1, 0, 0)
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn denied_start_keeps_the_original_receive_deadline() -> anyhow::Result<()> {
    let shell = fixture()?;
    let mut response = std::pin::pin!(request(&shell));
    assert!(poll!(&mut response).is_pending());
    tokio::time::advance(Duration::from_secs(3)).await;
    grant(&shell.hub);
    assert!(poll!(&mut response).is_pending());
    tokio::time::advance(plan::recv_wait() - Duration::from_secs(3)).await;
    let reply = tokio::time::timeout(Duration::from_millis(1), response).await??;
    assert_eq!(reply.status(), StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(shell.hub.upstream.0.load(Ordering::Relaxed), 0);
    assert_eq!(shell.hub.snapshot(shell.hub.at()).router.inflight, 0);
    Ok(())
}
