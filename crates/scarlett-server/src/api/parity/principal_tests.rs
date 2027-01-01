use axum::http::HeaderValue;

use super::*;

fn headers(pairs: &[(&str, &str)]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            axum::http::HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(value)?,
        );
    }
    Ok(map)
}

fn token(prefix: &str) -> String {
    format!("{prefix}_{}_{}", "a".repeat(32), "b".repeat(64))
}

async fn resolved(
    pairs: &[(&str, &str)],
    method: Method,
    loopback: bool,
) -> Result<Result<ApiPrincipal, ApiError>, Box<dyn std::error::Error>> {
    let map = headers(pairs)?;
    Ok(resolve(Inputs {
        headers: &map,
        method: &method,
        loopback,
        pool: None,
    })
    .await)
}

#[tokio::test]
async fn no_credential_off_loopback_is_refused_even_with_nothing_configured()
-> Result<(), Box<dyn std::error::Error>> {
    let outcome = resolved(&[], Method::GET, false).await?;
    assert_eq!(outcome.err(), Some(ApiError::Unauthorized(Rejection::Missing)));
    Ok(())
}

#[tokio::test]
async fn loopback_without_credential_is_the_local_principal()
-> Result<(), Box<dyn std::error::Error>> {
    let principal = resolved(&[], Method::GET, true).await?.map_err(|e| format!("{e:?}"))?;
    assert_eq!(principal.kind(), &PrincipalKind::Local);
    assert_eq!((principal.org(), principal.user()), ("local", "local"));
    assert_eq!(principal.projects(), &Projects::Any);
    assert!(principal.is_admin());
    Ok(())
}

#[tokio::test]
async fn malformed_credentials_are_invalid_not_loopback() -> Result<(), Box<dyn std::error::Error>> {
    let cookie_bad = format!("{SESSION_COOKIE}=garbage");
    for pairs in [
        vec![("authorization", "Bearer garbage")],
        vec![("authorization", "Bearer ")],
        vec![("authorization", "Bearer sct_short_short")],
        vec![("cookie", cookie_bad.as_str())],
    ] {
        let outcome = resolved(&pairs, Method::GET, true).await?;
        assert_eq!(
            outcome.err(),
            Some(ApiError::Unauthorized(Rejection::Invalid)),
            "{pairs:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn well_formed_credential_without_a_store_is_invalid() -> Result<(), Box<dyn std::error::Error>> {
    let value = format!("Bearer {}", token("sct"));
    let outcome = resolved(&[("authorization", value.as_str())], Method::GET, false).await?;
    assert_eq!(outcome.err(), Some(ApiError::Unauthorized(Rejection::Invalid)));
    Ok(())
}

#[tokio::test]
async fn a_token_in_the_cookie_is_invalid() -> Result<(), Box<dyn std::error::Error>> {
    let cookie = format!("{SESSION_COOKIE}={}", token("sct"));
    let outcome = resolved(&[("cookie", cookie.as_str())], Method::GET, false).await?;
    assert_eq!(outcome.err(), Some(ApiError::Unauthorized(Rejection::Invalid)));
    Ok(())
}

#[tokio::test]
async fn cookie_with_foreign_origin_is_refused_before_lookup() -> Result<(), Box<dyn std::error::Error>> {
    let cookie = format!("{SESSION_COOKIE}={}", token("scs"));
    let outcome = resolved(
        &[
            ("cookie", cookie.as_str()),
            ("host", "localhost:4111"),
            ("origin", "https://evil.example"),
        ],
        Method::POST,
        true,
    )
    .await?;
    assert_eq!(
        outcome.err(),
        Some(ApiError::Forbidden(Denial::CrossOrigin))
    );
    Ok(())
}

#[test]
fn same_origin_checks() -> Result<(), Box<dyn std::error::Error>> {
    let ok = [
        headers(&[("host", "api.example"), ("origin", "https://api.example")])?,
        headers(&[("host", "api.example:443"), ("origin", "https://api.example")])?,
        headers(&[("host", "localhost:4111"), ("origin", "http://localhost:4111")])?,
        headers(&[("host", "api.example")])?,
        headers(&[("host", "api.example"), ("sec-fetch-site", "same-origin")])?,
        headers(&[("host", "api.example"), ("sec-fetch-site", "none")])?,
    ];
    for map in &ok {
        assert!(check_same_origin(map, &Method::POST).is_ok(), "{map:?}");
    }
    let refused = [
        headers(&[("host", "localhost:4111"), ("origin", "http://localhost:4112")])?,
        headers(&[("host", "localhost:4111"), ("origin", "https://localhost:4111")])?,
        headers(&[("host", "localhost:4111"), ("origin", "null")])?,
        headers(&[("host", "localhost:4111"), ("origin", "http://evil.example")])?,
        headers(&[
            ("host", "localhost"),
            ("origin", "http://localhost"),
            ("origin", "http://localhost"),
        ])?,
        headers(&[("origin", "http://localhost")])?,
        headers(&[("host", "api.example"), ("sec-fetch-site", "cross-site")])?,
        headers(&[("host", "api.example"), ("sec-fetch-site", "same-site")])?,
    ];
    for map in &refused {
        assert!(check_same_origin(map, &Method::POST).is_err(), "{map:?}");
    }
    let same_site = headers(&[("host", "api.example"), ("sec-fetch-site", "same-site")])?;
    assert!(check_same_origin(&same_site, &Method::GET).is_ok());
    Ok(())
}

#[test]
fn bearer_wins_and_duplicates_are_invalid() -> Result<(), Box<dyn std::error::Error>> {
    let value = format!("Bearer {}", token("sct"));
    let cookie = format!("{SESSION_COOKIE}=x");
    let both = headers(&[("authorization", value.as_str()), ("cookie", cookie.as_str())])?;
    assert!(matches!(supplied(&both), Ok(Supplied::Bearer(_))));
    let twice = headers(&[
        ("authorization", value.as_str()),
        ("authorization", value.as_str()),
    ])?;
    assert!(supplied(&twice).is_err());
    let cookies = headers(&[("cookie", "a=b; scarlett_session=1; scarlett_session=2")])?;
    assert!(supplied(&cookies).is_err());
    let basic = headers(&[("authorization", "Basic abc")])?;
    assert!(matches!(supplied(&basic), Ok(Supplied::Nothing)));
    let lower = headers(&[("authorization", "bearer abc")])?;
    assert!(matches!(supplied(&lower), Ok(Supplied::Bearer(_))));
    Ok(())
}

#[test]
fn permission_patterns() {
    let principal = ApiPrincipal::for_test("o", "u", &["p"], PrincipalKind::Token);
    let granted = |scopes: &[&str], need: &str| principal.clone().with_scopes(scopes).permits(need);
    assert!(granted(&["*"], "agents:read"));
    assert!(granted(&["*:*"], "agents:read"));
    assert!(granted(&["agents:*"], "agents:read"));
    assert!(granted(&["*:read"], "agents:read"));
    assert!(granted(&["agents:read"], "agents:read"));
    assert!(!granted(&["agents:read"], "agents:write"));
    assert!(!granted(&["memory:*"], "agents:read"));
    assert!(!granted(&["*:write"], "agents:read"));
    assert!(!granted(&[], "agents:read"));
    assert!(!granted(&["agents"], "agents:read"));
    assert_eq!(
        principal.with_scopes(&[]).require("mcp:read"),
        Err(ApiError::Forbidden(Denial::Permission("mcp:read".to_owned())))
    );
}

#[test]
fn run_segment_follows_the_template() {
    assert_eq!(
        run_segment("/api/v1/runs/{id}/events", "/api/v1/runs/RUNA/events"),
        Some("RUNA")
    );
    assert_eq!(run_segment("/api/v1/runs", "/api/v1/runs"), None);
    assert_eq!(run_segment("/api/v1/sessions/{id}", "/api/v1/sessions/x"), None);
    assert_eq!(run_segment("/api/v1/runs/resolve", "/api/v1/runs/resolve"), None);
}

#[test]
fn worker_is_confined_to_its_own_run() {
    let worker = ApiPrincipal::for_test(
        "o",
        "u",
        &["p"],
        PrincipalKind::Worker {
            run: "RUNA".to_owned(),
        },
    );
    let template = Some("/api/v1/runs/{id}/events");
    assert_eq!(
        confine_worker(&worker, template, "/api/v1/runs/RUNA/events"),
        Ok(())
    );
    assert_eq!(
        confine_worker(&worker, template, "/api/v1/runs/RUNB/events"),
        Err(ApiError::not_found("Run not found"))
    );
    assert_eq!(
        confine_worker(&worker, Some("/api/v1/secrets"), "/api/v1/secrets"),
        Err(ApiError::Forbidden(Denial::Forbidden))
    );
    assert_eq!(
        confine_worker(&worker, None, "/api/agents"),
        Err(ApiError::Forbidden(Denial::Forbidden))
    );
    let user = ApiPrincipal::for_test("o", "u", &["p"], PrincipalKind::Token);
    assert_eq!(confine_worker(&user, None, "/anything"), Ok(()));
}
