use ai_deals_core::core::Cause;
use anyhow::{Context, ensure};
use axum::{
    extract::Request,
    http::{StatusCode, header},
    middleware::{self, Next},
    response::Response,
};
use http_body_util::BodyExt;
use scarlett_router::{
    net,
    plan::{Outbound, SegmentedBody},
    serve::{self, Reply, ReqwestUpstream, Upstream},
};
use serde_json::Value;
use std::{borrow::Cow, env, net::Ipv4Addr, num::NonZeroU16, sync::Arc};
use tokio::net::TcpListener;

const USAGE: &str = "usage: flow_local LISTEN_PORT MODEL_PORT MODEL_NAME";

struct LocalModel {
    upstream: ReqwestUpstream,
    url: String,
    name: Arc<str>,
}

#[derive(Clone)]
struct Local(Arc<LocalModel>);

impl Upstream for Local {
    async fn send(&self, outbound: Outbound<'_>) -> Result<Reply, Cause> {
        if outbound.bearer.is_some() || outbound.url != "http://127.0.0.1:11000/v1/chat/completions"
        {
            return Err(Cause::Status(403));
        }
        let bytes = outbound
            .body
            .collect()
            .await
            .map_err(|_| Cause::Stream)?
            .to_bytes();
        let Value::Object(mut fields) =
            serde_json::from_slice(&bytes).map_err(|_| Cause::Stream)?
        else {
            return Err(Cause::Status(400));
        };
        fields.remove("reasoning_effort");
        fields.remove("chat_template_kwargs");
        fields.insert("temperature".into(), 0.into());
        let limit = ["max_tokens", "max_completion_tokens", "n_predict"]
            .into_iter()
            .filter_map(|key| fields.remove(key)?.as_u64())
            .fold(256, u64::min)
            .max(1);
        fields.insert("max_tokens".into(), limit.into());
        fields.insert("model".into(), self.0.name.as_ref().into());
        let body = serde_json::to_vec(&fields).map_err(|_| Cause::Stream)?;
        self.0
            .upstream
            .send(Outbound {
                url: Cow::Owned(self.0.url.clone()),
                body: SegmentedBody::Single(body),
                bearer: None,
                anthropic_beta: None,
            })
            .await
    }
}

async fn local_only(request: Request, next: Next) -> Result<Response, StatusCode> {
    for value in request.headers().get_all(header::AUTHORIZATION) {
        if value != "Bearer local" {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(next.run(request).await)
}

fn app(
    model: NonZeroU16,
    name: Arc<str>,
) -> anyhow::Result<(axum::Router, impl Future<Output = ()>)> {
    let http = net::client().build()?;
    let local = Local(Arc::new(LocalModel {
        upstream: ReqwestUpstream(http.clone()),
        url: format!("http://127.0.0.1:{model}/v1/chat/completions"),
        name: Arc::clone(&name),
    }));
    let (app, background, _drain) = serve::single_local_app(http, local, name)?;
    Ok((app.layer(middleware::from_fn(local_only)), background))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = env::args_os().skip(1);
    let mut port = || {
        args.next()
            .and_then(|value| value.to_str()?.parse::<NonZeroU16>().ok())
            .context(USAGE)
    };
    let listen = port()?;
    let model = port()?;
    let name = args
        .next()
        .and_then(|s| s.into_string().ok())
        .context(USAGE)?;
    ensure!(args.next().is_none() && !name.trim().is_empty(), USAGE);
    ensure!(listen != model, "LISTEN_PORT and MODEL_PORT must differ");

    let (app, background) = app(model, name.into())?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, listen.get())).await?;
    tokio::spawn(background);
    eprintln!("Local-only AI Deals router ready at http://127.0.0.1:{listen}/v1");
    axum::serve(listener, app).await?;
    Ok(())
}

#[tokio::test]
async fn backend_failure_is_not_replayed_on_another_card() -> anyhow::Result<()> {
    use axum::{Router, body::Body, routing::post};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = NonZeroU16::try_from(listener.local_addr()?.port())?;
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&attempts);
    let backend = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            count.fetch_add(1, Ordering::Relaxed);
            async { StatusCode::SERVICE_UNAVAILABLE }
        }),
    );
    let (router, background) = app(port, "review-model".into())?;
    let request = Request::post("/v1/chat/completions")
        .header(header::AUTHORIZATION, "Bearer local")
        .body(Body::from(
            r#"{"model":"auto","messages":[{"role":"user","content":"hello"}]}"#,
        ))?;
    tokio::select! {
        result = axum::serve(listener, backend) => anyhow::bail!("backend stopped: {result:?}"),
        () = background => anyhow::bail!("router stopped"),
        result = router.oneshot(request) => {
            let response = result?;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()["x-ai-deals-requests"], "local=0");
            assert_eq!(attempts.load(Ordering::Relaxed), 1);
        }
    }
    Ok(())
}
