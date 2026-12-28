use ai_deals_core::{
    core::{Arrival, Attempt, Cause, Dispatch, Lane, Refusal, Status, WAIT_LIMIT_MS, WINDOW},
    domain::{Gpu, Millis, RequestId, SellerId, SessionId, Tokens},
    wire::{Body as Request, estimate_context},
};
use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};
use std::{borrow::Cow, fmt::Write as _, time::Duration};

#[derive(Clone)]
pub struct Tuning {
    pub no_local: bool,
    pub surplus: String,
    pub cloud_first: Duration,
    pub local_first: Duration,
    pub idle: Duration,
    /// Longest sleep between ticks. The core's own deadlines set the rest.
    pub tick: Duration,
    pub poll: Duration,
    pub redaction: crate::scrub::Policy,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            no_local: false,
            surplus: crate::SURPLUS.to_owned(),
            cloud_first: Duration::from_secs(120),
            local_first: Duration::from_secs(300),
            idle: Duration::from_secs(300),
            tick: Duration::from_secs(30),
            poll: Duration::from_secs(30),
            redaction: crate::scrub::Policy::default(),
        }
    }
}

const MAX_ANTHROPIC_BETA: usize = 512;

pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// Joins a router endpoint to a configured base URL while treating its path
/// as a prefix, whether or not the base URL ends in a slash.
pub(crate) fn join_base(base: &str, path: &str) -> String {
    let fallback = || format!("{}/{path}", base.trim_end_matches('/'));
    let Ok(mut url) = reqwest::Url::parse(base) else {
        return fallback();
    };
    {
        let Ok(mut segments) = url.path_segments_mut() else {
            return fallback();
        };
        segments.pop_if_empty();
        segments.extend(path.split('/'));
    }
    url.into()
}

fn valid_anthropic_beta(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ANTHROPIC_BETA
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b',' | b' '))
        && value.bytes().any(|b| b.is_ascii_alphanumeric())
}

fn anthropic_beta(headers: &HeaderMap) -> Option<Cow<'_, str>> {
    let mut values = headers.get_all("anthropic-beta").iter();
    let first = values.next()?;
    let Some(second) = values.next() else {
        let value = first.to_str().ok()?.trim();
        return valid_anthropic_beta(value).then_some(Cow::Borrowed(value));
    };
    let mut combined = String::new();
    for header in [first, second].into_iter().chain(values) {
        let value = header.to_str().ok()?.trim();
        if value.is_empty() {
            continue;
        }
        if !valid_anthropic_beta(value) {
            return None;
        }
        if !combined.is_empty() {
            combined.push(',');
        }
        if combined.len() + value.len() > MAX_ANTHROPIC_BETA {
            return None;
        }
        combined.push_str(value);
    }
    (!combined.is_empty()).then_some(Cow::Owned(combined))
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = header_str(headers, header::AUTHORIZATION.as_str())?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && token != "local")
        .then_some(token)
}

pub(crate) fn session(headers: &HeaderMap) -> Option<SessionId> {
    SessionId::try_from(header_str(headers, "x-ai-deals-session")?).ok()
}

pub fn arrival(id: RequestId, headers: &HeaderMap, body: &Request<'_>, len: usize) -> Arrival {
    let context = header_str(headers, "x-ai-deals-context")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or_else(|| estimate_context(len), Tokens::new);
    Arrival {
        id,
        root: header_str(headers, "x-ai-deals-root")
            .and_then(|s| SessionId::try_from(s).ok())
            .or_else(|| body.root.clone()),
        session: session(headers)
            .or_else(|| body.session.clone())
            .or_else(|| body.opening()),
        lane: if bearer(headers).is_some() {
            body.lane
        } else {
            Lane::Local
        },
        only: body.only.clone(),
        context,
        requested: body.requested.unwrap_or(Tokens::new(u32::MAX)),
    }
}

pub enum SegmentedBody {
    Single(Vec<u8>),
    Split {
        frames: std::vec::IntoIter<bytes::Bytes>,
        remaining: u64,
    },
}

impl SegmentedBody {
    fn new(request: &Request<'_>, dispatch: &Dispatch) -> Self {
        if request.shared_len() < 4096 {
            let mut out = Vec::new();
            request.render(dispatch, &mut out);
            return Self::Single(out);
        }
        let mut frames = Vec::new();
        let mut control = Vec::with_capacity(512);
        request.render_parts(dispatch, &mut control, |prefix, bytes| {
            if bytes.len() < 4096 {
                prefix.extend_from_slice(bytes);
            } else {
                frames.push(bytes::Bytes::from(std::mem::take(prefix)));
                frames.push(bytes.clone());
            }
        });
        frames.push(bytes::Bytes::from(control));
        Self::Split {
            remaining: frames.iter().map(|frame| frame.len() as u64).sum(),
            frames: frames.into_iter(),
        }
    }
}

impl http_body::Body for SegmentedBody {
    type Data = bytes::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let frame = match &mut *self {
            Self::Single(data) => {
                (!data.is_empty()).then(|| bytes::Bytes::from(std::mem::take(data)))
            }
            Self::Split { frames, remaining } => frames
                .next()
                .inspect(|frame| *remaining -= frame.len() as u64),
        };
        std::task::Poll::Ready(frame.map(|data| Ok(http_body::Frame::data(data))))
    }

    fn is_end_stream(&self) -> bool {
        self.size_hint().exact() == Some(0)
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(match self {
            Self::Single(data) => data.len() as u64,
            Self::Split { remaining, .. } => *remaining,
        })
    }
}

#[test]
fn only_the_explicit_prefix_pins_a_model() -> anyhow::Result<()> {
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, "Bearer key".parse()?);
    for (name, only) in [
        ("only/gpt-6-luna", Some("gpt-6-luna")),
        ("ai-deals/only/gpt-6-luna", Some("gpt-6-luna")),
        ("only/local", Some("local")),
        ("gpt-6-luna", None),
        ("ai-deals/auto", None),
        ("only", None),
        ("not a model!", None),
    ] {
        let raw = serde_json::to_vec(&json!({"model": name, "messages": []}))?;
        let request = Request::parse(&raw)?;
        let arrival = arrival(RequestId::new(1), &headers, &request, raw.len());
        assert_eq!(arrival.lane, Lane::Auto, "{name}");
        assert_eq!(arrival.only.as_ref().map(|m| m.as_str()), only, "{name}");
    }
    assert!(Request::parse(br#"{"model":"only/","messages":[]}"#).is_err());
    Ok(())
}

#[tokio::test]
async fn segmented_retry_preserves_wire_bytes_and_length() -> anyhow::Result<()> {
    use http_body::Body as _;
    use http_body_util::BodyExt as _;
    for escape in ["", r"\uD800"] {
        let raw = bytes::Bytes::from(format!(
            r#"{{"model":"auto","m\u0065ssages":["{}{escape}"],"tools":["{}"],"stream":true}}"#,
            "x".repeat(8192),
            "y".repeat(4096)
        ));
        let request = Request::parse_shared(&raw)?;
        for gpu in [Gpu::Rtx5090, Gpu::Rtx3090] {
            let dispatch = Dispatch {
                attempt: Attempt::Local(gpu),
                max_tokens: Tokens::new(12),
            };
            let mut body = SegmentedBody::new(&request, &dispatch);
            let mut expected = Vec::new();
            Request::parse(&raw)?.render(&dispatch, &mut expected);
            let mut actual = Vec::new();
            while let Some(frame) = body.frame().await {
                let data = frame?
                    .into_data()
                    .map_err(|_| anyhow::anyhow!("unexpected trailer"))?;
                actual.extend_from_slice(&data);
                assert_eq!(
                    body.size_hint().exact(),
                    Some((expected.len() - actual.len()) as u64)
                );
            }
            assert_eq!(actual, expected);
            assert!(body.is_end_stream());
        }
    }
    Ok(())
}

pub struct Outbound<'a> {
    pub url: Cow<'static, str>,
    pub body: SegmentedBody,
    pub bearer: Option<&'a str>,
    pub anthropic_beta: Option<Cow<'a, str>>,
}

pub fn outbound<'a>(
    dispatch: &Dispatch,
    headers: &'a HeaderMap,
    tuning: &Tuning,
    request: &Request<'_>,
) -> Outbound<'a> {
    let (url, bearer, anthropic_beta) = match &dispatch.attempt {
        Attempt::Cloud(route) => (
            Cow::Owned(join_base(
                &tuning.surplus,
                &format!("min{}/v1/chat/completions", route.floor.get()),
            )),
            bearer(headers),
            anthropic_beta(headers),
        ),
        Attempt::Local(gpu) => {
            let url = match gpu {
                Gpu::Rtx5090 => "http://127.0.0.1:11000/v1/chat/completions",
                Gpu::Rtx3090 => "http://127.0.0.1:11001/v1/chat/completions",
            };
            (Cow::Borrowed(url), None, None)
        }
    };
    Outbound {
        url,
        body: SegmentedBody::new(request, dispatch),
        bearer,
        anthropic_beta,
    }
}

pub fn first_wait(dispatch: &Dispatch, tuning: &Tuning) -> Duration {
    match &dispatch.attempt {
        Attempt::Cloud(_) => tuning.cloud_first,
        Attempt::Local(_) => tuning.local_first,
    }
}

pub fn recv_wait() -> Duration {
    Duration::from_millis(WAIT_LIMIT_MS.unsigned_abs()) + Duration::from_secs(30)
}

pub fn cause(e: &reqwest::Error) -> Cause {
    if e.is_connect() {
        Cause::Connect
    } else if e.is_timeout() {
        Cause::Timeout
    } else {
        Cause::Stream
    }
}

pub fn seller(headers: &reqwest::header::HeaderMap) -> Option<SellerId> {
    let raw = headers.get("x-si-provider-family")?.to_str().ok()?;
    if raw.eq_ignore_ascii_case("unknown") {
        return None;
    }
    SellerId::try_from(raw).ok()
}

pub fn route_label(dispatch: &Dispatch, seller: Option<&SellerId>) -> String {
    match &dispatch.attempt {
        Attempt::Cloud(r) => format!(
            "surplus/{}@{}",
            r.model,
            seller.map_or("?", SellerId::as_str)
        ),
        Attempt::Local(g) => format!("local/{}", g.name()),
    }
}

pub fn error_json(kind: &str, message: &str) -> Value {
    json!({"error":{"message":message,"type":kind,"code":kind}})
}

pub struct Refused {
    pub status: StatusCode,
    pub body: Value,
    pub retry_after: bool,
}

pub fn refusal(refusal: Refusal, context: Tokens) -> Refused {
    match refusal {
        Refusal::Context => Refused {
            status: StatusCode::BAD_REQUEST,
            body: error_json(
                "context_length_exceeded",
                &format!(
                    "This model's maximum context length is {WINDOW} tokens. However, your messages resulted in {} tokens.",
                    context.get()
                ),
            ),
            retry_after: false,
        },
        Refusal::Busy | Refusal::Waited => Refused {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: error_json(
                "overloaded",
                "model router: admission limit or queue timeout reached",
            ),
            retry_after: true,
        },
        r => Refused {
            status: StatusCode::BAD_GATEWAY,
            body: error_json("upstream_unavailable", &format!("model router: {r:?}")),
            retry_after: false,
        },
    }
}

pub fn render(s: &Status, at: Millis) -> String {
    let mut out = String::new();
    let books = s
        .books_at
        .map_or("never".into(), |b| format!("{}s ago", at.since(b) / 1000));
    let _ = writeln!(
        out,
        "Books: {books} · local Qwen AA {}",
        s.local.as_deref().unwrap_or("?")
    );
    if s.no_local {
        let _ = writeln!(out, "Cloud only · local models disabled");
    }
    if s.plan.is_empty() {
        let fallback = if s.no_local { "no route" } else { "GPUs" };
        let _ = writeln!(
            out,
            "Cloud: nothing smarter than local at or below $0.02/M output → {fallback}"
        );
    }
    for (i, r) in s.plan.iter().enumerate() {
        let sellers: Vec<&str> = r.ids().map(SellerId::as_str).collect();
        let _ = writeln!(
            out,
            "{}. {} AA {} · quote ${:.6}/M out · gate min{} · {}",
            i + 1,
            r.model,
            r.score,
            r.output.get() as f64 / 1e6,
            r.floor.get(),
            sellers.join(" → ")
        );
    }
    if !s.no_local {
        for (g, c) in Gpu::ALL.iter().zip(s.cards) {
            let down = if c.down_until > at {
                format!(" (down {})", when(c.down_until, at))
            } else {
                String::new()
            };
            let _ = writeln!(out, "{}: {}/{} busy{down}", g.name(), c.busy, Gpu::SLOTS);
        }
    }
    let _ = writeln!(
        out,
        "Queue {} across {} roots · in flight {} · cloud busy {}/{} · sessions {}",
        s.waiting, s.waiting_roots, s.inflight, s.cloud_busy, s.cloud_limit, s.sessions
    );
    for (m, until) in &s.supply_paused {
        let _ = writeln!(out, "Supply: {m} paused for {}", when(*until, at));
    }
    for (m, until) in &s.ejected {
        let _ = writeln!(
            out,
            "Overcharge: {m} paused for at most {}",
            when(*until, at)
        );
    }
    for fault in s.recent_failures.iter().rev() {
        let _ = write!(
            out,
            "Cloud failure {} ago · {} · ",
            when(at, fault.at),
            fault.model
        );
        match fault.cause {
            Cause::Status(status) => {
                let _ = write!(out, "HTTP {status}");
            }
            cause => {
                let _ = write!(out, "{cause:?}");
            }
        }
        match (&fault.seller, &fault.first_choice) {
            (Some(seller), _) => {
                let _ = writeln!(out, " · seller {seller}");
            }
            (None, Some(first)) => {
                let _ = writeln!(out, " · seller unknown (first choice {first})");
            }
            (None, None) => out.push('\n'),
        }
    }
    let l = s.ledger;
    let _ = writeln!(
        out,
        "Requests {} · cloud attempts {} · local attempts {} · failovers {} · refused {} · overcharges {} · spend ${:.6}",
        l.arrived,
        l.cloud,
        l.local,
        l.failovers,
        l.rejected,
        l.overcharges,
        l.spend.get() as f64 / 1e6
    );
    out
}

#[test]
fn adapter_preserves_seller_and_token_case() -> anyhow::Result<()> {
    let mut h = HeaderMap::new();
    h.insert(header::AUTHORIZATION, "bearer  MiXeD".parse()?);
    h.insert("x-si-provider-family", "FastCo".parse()?);
    assert_eq!(bearer(&h), Some("MiXeD"));
    assert_eq!(seller(&h).as_ref().map(SellerId::as_str), Some("FastCo"));
    h.insert(header::AUTHORIZATION, "BEARER local".parse()?);
    assert_eq!(bearer(&h), None);
    Ok(())
}

#[test]
fn configured_base_url_joining_normalizes_trailing_slashes_and_keeps_prefix() {
    for base in ["https://example.test", "https://example.test/"] {
        assert_eq!(
            join_base(base, "min80/v1/chat/completions"),
            "https://example.test/min80/v1/chat/completions"
        );
        assert_eq!(
            join_base(base, "api/markets/model-x"),
            "https://example.test/api/markets/model-x"
        );
        assert_eq!(
            join_base(base, "api/analytics/performance/model-x"),
            "https://example.test/api/analytics/performance/model-x"
        );
    }
    for base in [
        "https://example.test/prefix",
        "https://example.test/prefix/",
    ] {
        assert_eq!(
            join_base(base, "api/markets/model-x"),
            "https://example.test/prefix/api/markets/model-x"
        );
        assert_eq!(
            join_base(base, "api/analytics/performance/model-x"),
            "https://example.test/prefix/api/analytics/performance/model-x"
        );
        assert_eq!(
            join_base(base, "min80/v1/chat/completions"),
            "https://example.test/prefix/min80/v1/chat/completions"
        );
    }
}

#[test]
fn session_priority_prefers_header_then_body_then_cache_key_then_opening() -> anyhow::Result<()> {
    let messages = json!([{"role": "user", "content": "hello priority"}]);
    let opening_raw = serde_json::to_vec(&json!({"model": "auto", "messages": messages}))?;
    let opening_req = Request::parse(&opening_raw)?;
    let expected_opening = opening_req
        .opening()
        .ok_or_else(|| anyhow::anyhow!("missing opening session"))?;

    // 4. Opening fallback when no header, ai_deals_session, or prompt_cache_key is present.
    let empty_headers = HeaderMap::new();
    let arr = arrival(
        RequestId::new(1),
        &empty_headers,
        &opening_req,
        opening_raw.len(),
    );
    assert_eq!(arr.session, Some(expected_opening));

    // 3. prompt_cache_key wins over Body::opening().
    let cache_raw = serde_json::to_vec(&json!({
        "model": "auto",
        "prompt_cache_key": "cache-session-key",
        "messages": messages,
    }))?;
    let cache_req = Request::parse(&cache_raw)?;
    let arr = arrival(
        RequestId::new(2),
        &empty_headers,
        &cache_req,
        cache_raw.len(),
    );
    assert_eq!(
        arr.session.as_ref().map(SessionId::as_str),
        Some("cache-session-key")
    );

    // 2. ai_deals_session body wins over prompt_cache_key and Body::opening().
    let body_raw = serde_json::to_vec(&json!({
        "model": "auto",
        "ai_deals_session": "body-session",
        "prompt_cache_key": "cache-session-key",
        "messages": messages,
    }))?;
    let body_req = Request::parse(&body_raw)?;
    let arr = arrival(RequestId::new(3), &empty_headers, &body_req, body_raw.len());
    assert_eq!(
        arr.session.as_ref().map(SessionId::as_str),
        Some("body-session")
    );

    // 1. x-ai-deals-session header wins over ai_deals_session, prompt_cache_key, and opening.
    let mut headers = HeaderMap::new();
    headers.insert("x-ai-deals-session", "header-session".parse()?);
    let arr = arrival(RequestId::new(4), &headers, &body_req, body_raw.len());
    assert_eq!(
        arr.session.as_ref().map(SessionId::as_str),
        Some("header-session")
    );
    Ok(())
}

#[test]
fn anthropic_beta_header_is_allowlisted_bounded_and_cloud_only() -> anyhow::Result<()> {
    use ai_deals_core::{
        book::{Pick, Route},
        domain::{Floor, Micro, ModelId, Score},
    };
    use std::sync::Arc;

    let cloud_dispatch = Dispatch {
        attempt: Attempt::Cloud(Arc::new(Route {
            model: ModelId::try_from("claude-sonnet")?,
            score: Score::try_from(80.0)?,
            floor: Floor::MAX,
            sellers: [Pick {
                id: SellerId::try_from("s1")?,
                input: Micro::new(100),
            }]
            .into_iter()
            .collect(),
            output: Micro::new(200),
        })),
        max_tokens: Tokens::new(16),
    };
    let local_dispatch = Dispatch {
        attempt: Attempt::Local(Gpu::Rtx5090),
        max_tokens: Tokens::new(16),
    };
    let tuning = Tuning::default();
    let raw = br#"{"model":"auto","messages":[]}"#;
    let req = Request::parse(raw)?;

    // Absent
    let empty = HeaderMap::new();
    assert_eq!(
        outbound(&cloud_dispatch, &empty, &tuning, &req).anthropic_beta,
        None
    );

    // Valid single value (trimmed)
    let mut single = HeaderMap::new();
    single.insert("anthropic-beta", "  prompt-caching-2024-07-31  ".parse()?);
    assert_eq!(
        outbound(&cloud_dispatch, &single, &tuning, &req)
            .anthropic_beta
            .as_deref(),
        Some("prompt-caching-2024-07-31")
    );
    // Local dispatch never forwards anthropic-beta
    assert_eq!(
        outbound(&local_dispatch, &single, &tuning, &req).anthropic_beta,
        None
    );

    // Valid comma-separated and multiple header lines
    let mut multi = HeaderMap::new();
    multi.append("anthropic-beta", "prompt-caching-2024-07-31".parse()?);
    multi.append("anthropic-beta", "extended-cache-ttl-2025-04-11".parse()?);
    assert_eq!(
        outbound(&cloud_dispatch, &multi, &tuning, &req)
            .anthropic_beta
            .as_deref(),
        Some("prompt-caching-2024-07-31,extended-cache-ttl-2025-04-11")
    );

    // Empty, punctuation-only, invalid characters, and oversized (>512 bytes) are dropped
    let too_long = "a".repeat(MAX_ANTHROPIC_BETA + 1);
    for bad in [
        "",
        "   ",
        ",,,",
        "prompt-caching;evil=1",
        "bad/value",
        "\"quoted\"",
        too_long.as_str(),
    ] {
        let mut h = HeaderMap::new();
        h.insert("anthropic-beta", bad.parse()?);
        assert_eq!(
            outbound(&cloud_dispatch, &h, &tuning, &req).anthropic_beta,
            None,
            "should reject {bad:?}"
        );
    }

    // Multiple header lines exceeding MAX_ANTHROPIC_BETA combined are dropped
    let mut too_long_multi = HeaderMap::new();
    too_long_multi.append("anthropic-beta", "a".repeat(300).parse()?);
    too_long_multi.append("anthropic-beta", "b".repeat(300).parse()?);
    assert_eq!(
        outbound(&cloud_dispatch, &too_long_multi, &tuning, &req).anthropic_beta,
        None
    );
    Ok(())
}

#[tokio::test]
async fn outbound_preserves_prompt_cache_fields_for_single_and_split_bodies() -> anyhow::Result<()>
{
    use ai_deals_core::{
        book::{Pick, Route},
        domain::{Floor, Micro, ModelId, Score},
    };
    use http_body_util::BodyExt as _;
    use std::sync::Arc;

    let dispatch = Dispatch {
        attempt: Attempt::Cloud(Arc::new(Route {
            model: ModelId::try_from("claude-sonnet")?,
            score: Score::try_from(80.0)?,
            floor: Floor::MAX,
            sellers: [Pick {
                id: SellerId::try_from("s1")?,
                input: Micro::new(100),
            }]
            .into_iter()
            .collect(),
            output: Micro::new(200),
        })),
        max_tokens: Tokens::new(32),
    };
    let tuning = Tuning::default();
    let headers = HeaderMap::new();

    for padding in [16usize, 8192] {
        let input = json!({
            "model": "auto",
            "ai_deals_session": "strip-me",
            "prompt_cache_key": "cache-key-preserve-1234",
            "prompt_cache_retention": "24h",
            "prompt_cache_options": {"ttl": "1h"},
            "cache_control": {"type": "ephemeral"},
            "messages": [
                {
                    "role": "system",
                    "content": [{
                        "type": "text",
                        "text": "s".repeat(padding),
                        "cache_control": {"type": "ephemeral", "ttl": "1h"}
                    }]
                },
                {"role": "user", "content": "hi"}
            ],
            "tools": [
                {
                    "type": "function",
                    "function": {"name": "lookup", "parameters": {"type": "object"}},
                    "cache_control": {"type": "ephemeral"}
                }
            ]
        });
        let raw = bytes::Bytes::from(serde_json::to_vec(&input)?);
        let req = Request::parse_shared(&raw)?;
        let out = outbound(&dispatch, &headers, &tuning, &req);
        let collected = out.body.collect().await?.to_bytes();
        let parsed: Value = serde_json::from_slice(&collected)?;
        assert!(parsed.get("ai_deals_session").is_none());
        assert_eq!(parsed["prompt_cache_key"], input["prompt_cache_key"]);
        assert_eq!(
            parsed["prompt_cache_retention"],
            input["prompt_cache_retention"]
        );
        assert_eq!(
            parsed["prompt_cache_options"],
            input["prompt_cache_options"]
        );
        assert_eq!(parsed["cache_control"], input["cache_control"]);
        assert_eq!(parsed["messages"], input["messages"]);
        assert_eq!(parsed["tools"], input["tools"]);
    }
    Ok(())
}

fn when(at: Millis, now: Millis) -> String {
    format!("{}s", at.since(now).max(0) / 1000)
}
