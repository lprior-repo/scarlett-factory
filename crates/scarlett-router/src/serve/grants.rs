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
    fixture_with(approvals(crate::SURPLUS, &["a"], &["test"])?)
}

fn fixture_with(destination_approvals: crate::approvals::DestinationApprovals) -> anyhow::Result<Shell<Counted>> {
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
            destination_approvals,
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

pub(super) const SCOPE: &str = r#"["org","project-a","approver"]"#;
const BODY: &str = r#"{"model":"auto","messages":[{"role":"user","content":"hi"}]}"#;

pub(super) fn approvals(
    gateway: &str,
    sellers: &[&str],
    keys: &[&str],
) -> anyhow::Result<crate::approvals::DestinationApprovals> {
    use sha2::{Digest, Sha256};
    let records: Vec<_> = keys.iter().map(|key| serde_json::json!({
        "credential_sha256": hex::encode(Sha256::digest(key)),
        "organization": "org", "project": "project-a", "principal": "approver",
        "gateway": gateway, "sellers": sellers,
    })).collect();
    Ok(crate::approvals::DestinationApprovals::from_json(&serde_json::to_vec(&records)?)?)
}

async fn request(shell: &Shell<Counted>) -> anyhow::Result<Response> {
    request_with(shell, BODY, SCOPE, false).await
}

async fn request_with(
    shell: &Shell<Counted>, raw: &str, scope: &str, forged: bool,
) -> anyhow::Result<Response> {
    use tower::ServiceExt;
    let router = Router::new()
        .route("/v1/chat/completions", post(telemetry::chat::<Counted>))
        .with_state(shell.clone());
    let mut request = axum::http::Request::post("/v1/chat/completions")
        .header(header::AUTHORIZATION, "Bearer test")
        .header(crate::approvals::SCOPE_HEADER, scope);
    if forged {
        request = request
            .header("x-scarlett-approved-sellers", "a")
            .header("x-scarlett-approved-gateway", crate::SURPLUS);
    }
    Ok(router.oneshot(request.body(Body::from(raw.to_owned()))?).await?)
}

async fn decision(
    stored: crate::approvals::DestinationApprovals, raw: &str, scope: &str, forged: bool,
) -> anyhow::Result<(Response, u64)> {
    let shell = fixture_with(stored)?;
    tokio::time::advance(Duration::from_secs(10)).await;
    let mut response = std::pin::pin!(request_with(&shell, raw, scope, forged));
    assert!(poll!(&mut response).is_pending());
    grant(&shell.hub);
    Ok((response.await?, shell.hub.upstream.0.load(Ordering::Relaxed)))
}

async fn assert_refused(response: Response, sends: u64) -> anyhow::Result<()> {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(sends, 0);
    let bytes = axum::body::to_bytes(response.into_body(), 4096).await?;
    let body: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["error"]["code"], "disclosure_not_approved");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn forged_destination_approval_headers_are_refused() -> anyhow::Result<()> {
    let (response, sends) = decision(Default::default(), BODY, SCOPE, true).await?;
    assert_refused(response, sends).await
}

#[tokio::test(start_paused = true)]
async fn stored_destination_approval_allows_cloud_chat() -> anyhow::Result<()> {
    let stored = approvals(crate::SURPLUS, &["a"], &["test"])?;
    let (response, sends) = decision(stored, BODY, SCOPE, false).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(sends, 1);
    let bytes = axum::body::to_bytes(response.into_body(), 4096).await?;
    let body: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["choices"][0]["message"]["content"], "ok");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn destination_approval_from_another_project_is_refused() -> anyhow::Result<()> {
    let stored = approvals(crate::SURPLUS, &["a"], &["test"])?;
    let other_project = r#"["org","project-b","approver"]"#;
    let (response, sends) = decision(stored, BODY, other_project, false).await?;
    assert_refused(response, sends).await
}

#[tokio::test(start_paused = true)]
async fn cloud_disclosure_rejects_provider_state_and_unapproved_destinations() -> anyhow::Result<()> {
    let stateful = r#"{"model":"auto","messages":[{"role":"user","content":"hi"}],"previous_response_id":"remote"}"#;
    for (raw, gateway, sellers) in [
        (stateful, crate::SURPLUS, &["a"][..]),
        (BODY, crate::SURPLUS, &["other"][..]),
        (BODY, "https://not-approved.example", &["a"][..]),
    ] {
        let stored = approvals(gateway, sellers, &["test"])?;
        let (response, sends) = decision(stored, raw, SCOPE, false).await?;
        assert_refused(response, sends).await?;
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
