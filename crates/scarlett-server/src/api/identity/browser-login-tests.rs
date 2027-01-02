use super::{login::Policy, sso::Provider, unconfigured_auth};
use axum::{Json, Router, body::Body, extract::Request, http::{StatusCode, header}, response::Response, routing::{get,post}};
use serde_json::json;
use crate::units::contract::{ApiPrincipal, CredentialStore};
use jiff::Timestamp;
use url::Url;

type Result = std::result::Result<(),Box<dyn std::error::Error>>;

fn cookie(response: &Response) -> &str {
    let value = response.headers()[header::SET_COOKIE].to_str().unwrap();
    for flag in ["Secure", "HttpOnly", "SameSite=Lax", "Path=/"] { assert!(value.contains(flag)) }
    value.split(';').next().unwrap()
}

fn request(pool: &sqlx::PgPool, path: &str, session: &str, body: String) -> Request {
    Request::builder().extension(crate::connection_metadata::loopback()).extension(pool.clone())
        .extension(Policy { enabled:true, signup:true }).method("POST").uri(format!("/api/auth/{path}"))
        .header(header::HOST,"localhost").header(header::COOKIE,session)
        .header(header::ORIGIN,"http://localhost").header("sec-fetch-site","same-origin")
        .header(header::CONTENT_TYPE,"application/json").body(Body::from(body)).unwrap()
}

#[tokio::test]
async fn password_login_rotates_and_logout_blocks_refresh() -> Result {
    let Some(lab) = crate::fresh_schema::tests::Lab::open("browser_accounts").await? else { return Ok(()) };
    let pool = &lab.pool;
    let body = |email:&str, password:&str| json!({"email":email,"password":password}).to_string();
    let valid = body("alice@example.test","my long password");
    let mut disabled = request(pool,"credentials/sign-up","",valid.clone());
    disabled.extensions_mut().insert(Policy { enabled:true, signup:false });
    assert_eq!(unconfigured_auth(disabled).await.status(),StatusCode::FORBIDDEN);
    let registered = unconfigured_auth(request(pool,"credentials/sign-up","",valid.clone())).await;
    assert_eq!(registered.status(), StatusCode::OK);
    let mut failures = Vec::new();
    for email in ["alice@example.test","unknown@example.test"] {
        let response = unconfigured_auth(request(pool,"credentials/sign-in","",body(email,"wrong password"))).await;
        assert_eq!(response.status(),StatusCode::UNAUTHORIZED);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        failures.push(axum::body::to_bytes(response.into_body(),1024).await?);
    }
    assert_eq!(failures[0],failures[1]);
    let signed = unconfigured_auth(request(pool,"credentials/sign-in","",valid)).await;
    assert_eq!(signed.status(),StatusCode::OK);
    let old = cookie(&signed);
    let refreshed = unconfigured_auth(request(pool,"refresh",old,String::new())).await;
    assert_eq!(refreshed.status(),StatusCode::OK);
    let current = cookie(&refreshed);
    assert_ne!(old,current);
    let resolve = async |cookie: &str| {
        let lookup = request(pool, "me", cookie, String::new());
        ApiPrincipal::resolve(pool, &lookup, Timestamp::now()).await
    };
    assert!(resolve(old).await.is_err());
    let user = resolve(current).await.unwrap();
    assert_eq!(user.user_id(),resolve(cookie(&registered)).await.unwrap().user_id());
    let role = Request::builder().extension(crate::connection_metadata::loopback()).extension(pool.clone())
        .extension(user).uri("/api/auth/roles/admin/permissions").body(Body::empty())?;
    let response = unconfigured_auth(role).await;
    assert_eq!(response.status(),StatusCode::FORBIDDEN);
    let logged_out = unconfigured_auth(request(pool,"logout",current,String::new())).await;
    assert_eq!(logged_out.status(),StatusCode::OK);
    assert!(logged_out.headers()[header::SET_COOKIE].to_str()?.contains("Max-Age=0"));
    assert!(resolve(current).await.is_err());
    assert_eq!(unconfigured_auth(request(pool,"refresh",current,String::new())).await.status(),StatusCode::UNAUTHORIZED);
    lab.finish().await
}

#[test]
fn absent_password_digest_never_matches() {
    assert!(!super::login::password_matches(None, &[0; 32]));
    assert!(super::login::password_matches(Some(&[0; 32]), &[0; 32]));
}

#[tokio::test]
async fn passwordless_account_and_duplicate_registration_are_rejected() -> Result {
    let Some(lab) = crate::fresh_schema::tests::Lab::open("browser_passwordless").await? else { return Ok(()) };
    let pool = &lab.pool;
    let email = "passwordless-regression@example.test";
    super::login::lookup(pool, "password", email).await?;
    let id = uuid::Uuid::new_v4();
    super::login::register(pool, "password", email, id, None).await?.ok_or("registration failed")?;
    let body = json!({"email":email,"password":"my long password"}).to_string();
    for path in ["credentials/sign-in", "credentials/sign-up"] {
        let response = unconfigured_auth(request(pool, path, "", body.clone())).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    let account: (uuid::Uuid, Option<Vec<u8>>) = sqlx::query_as("SELECT id, digest FROM scarlett_login_accounts WHERE issuer=$1 AND subject=$2")
        .bind("password").bind(email).fetch_one(pool).await?;
    assert_eq!(account.0, id);
    assert!(account.1.is_none());
    lab.finish().await
}

#[tokio::test]
async fn refresh_failure_preserves_session_and_concurrent_refresh_has_one_winner() -> Result {
    let Some(lab) = crate::fresh_schema::tests::Lab::open("browser_rotation_atomic").await? else { return Ok(()) };
    let pool = &lab.pool;
    let registered = unconfigured_auth(request(pool, "credentials/sign-up", "", json!({"email":"atomic@example.test","password":"my long password"}).to_string())).await;
    assert_eq!(registered.status(), StatusCode::OK);
    let original = cookie(&registered).to_owned();
    sqlx::raw_sql("CREATE FUNCTION reject_session_insert() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'rejected'; END $$; CREATE TRIGGER reject_session_insert BEFORE INSERT ON scarlett_api_credentials FOR EACH ROW EXECUTE FUNCTION reject_session_insert()").execute(pool).await?;
    let failed = unconfigured_auth(request(pool, "refresh", &original, String::new())).await;
    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(ApiPrincipal::resolve(pool, &request(pool, "me", &original, String::new()), Timestamp::now()).await.is_ok());
    sqlx::raw_sql("DROP TRIGGER reject_session_insert ON scarlett_api_credentials; DROP FUNCTION reject_session_insert()").execute(pool).await?;
    let (first, second) = tokio::join!(
        unconfigured_auth(request(pool, "refresh", &original, String::new())),
        unconfigured_auth(request(pool, "refresh", &original, String::new())),
    );
    let (winner, loser) = if first.status() == StatusCode::OK { (first, second) } else { (second, first) };
    assert_eq!(winner.status(), StatusCode::OK);
    assert_eq!(loser.status(), StatusCode::UNAUTHORIZED);
    assert!(ApiPrincipal::resolve(pool, &request(pool, "me", cookie(&winner), String::new()), Timestamp::now()).await.is_ok());
    assert!(ApiPrincipal::resolve(pool, &request(pool, "me", &original, String::new()), Timestamp::now()).await.is_err());
    lab.finish().await
}

#[test]
fn login_limits_distinct_accounts_independently() {
    use std::collections::HashMap;
    use crate::units::contract::principal::hash_token;
    let mut prefixes = HashMap::new();
    let (first, second) = (0..=65536).find_map(|n| {
        let email = format!("limit-{n}@example.test");
        let digest = hash_token(&email);
        let prefix = [digest[0], digest[1]];
        prefixes.insert(prefix, email.clone()).map(|previous| (previous, email))
    }).unwrap();
    for _ in 0..10 { assert!(super::login::allowed(&first)); }
    assert!(!super::login::allowed(&first));
    assert!(super::login::allowed(&second));
}

#[tokio::test]
async fn sso_rate_limit_is_isolated_by_connection_peer() -> Result {
    let Some(lab) = crate::fresh_schema::tests::Lab::open("browser_sso_peer_limit").await? else { return Ok(()) };
    let base = Url::parse("https://rate-limit.example/")?;
    let provider = Provider { authorize:base.join("authorize")?, token:base.join("token")?, profile:base.join("profile")?,
        client:uuid::Uuid::new_v4().to_string(), secret:"test-only".into(), origin:"https://studio.example".into() };
    let send = |address: [u8; 4], port: u16| {
        let metadata = crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from((address, port)), std::net::SocketAddr::from(([127, 0, 0, 1], 4111)));
        unconfigured_auth(Request::builder().extension(metadata).extension(lab.pool.clone())
            .extension(provider.clone()).uri("/api/auth/sso/login").body(Body::empty()).unwrap())
    };
    for port in 10000..10010 {
        assert_eq!(send([192, 0, 2, 1], port).await.status(), StatusCode::FOUND);
    }
    assert_eq!(send([192, 0, 2, 1], 11000).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send([192, 0, 2, 2], 10000).await.status(), StatusCode::FOUND);
    lab.finish().await
}

#[tokio::test]
async fn credential_mutations_require_trusted_browser_metadata() -> Result {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let body = json!({"email":"origin@example.test","password":"long enough password"}).to_string();
    for path in ["credentials/sign-in", "credentials/sign-up", "refresh", "logout"] {
        for missing in [header::ORIGIN.as_str(), "sec-fetch-site"] {
            let mut req = request(&pool, path, "", body.clone());
            req.headers_mut().remove(missing);
            let status = unconfigured_auth(req).await.status();
            assert!(status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED);
        }
        let mut req = request(&pool, path, "", body.clone());
        req.headers_mut().insert(header::ORIGIN, "https://foreign.example".parse()?);
        let status = unconfigured_auth(req).await.status();
        assert!(status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

#[tokio::test]
async fn sso_rejects_foreign_redirect_and_consumes_bound_state_once() -> Result {
    let Some(lab) = crate::fresh_schema::tests::Lab::open("browser_sso").await? else { return Ok(()) };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = Url::parse(&format!("http://{}/",listener.local_addr()?))?;
    let provider = Provider { authorize:base.join("authorize")?, token:base.join("token")?, profile:base.join("profile")?,
        client:"browser".into(), secret:"test-only".into(), origin:"https://studio.example".into() };
    let send = |path:&str, cookie:&str| unconfigured_auth(Request::builder().extension(crate::connection_metadata::loopback())
        .extension(lab.pool.clone()).extension(provider.clone()).extension(Policy { enabled:false,signup:true })
        .uri(format!("/api/auth/sso/{path}")).header(header::COOKIE,cookie).body(Body::empty()).unwrap());
    assert_eq!(send("login?redirect_uri=https://foreign.example/","").await.status(),StatusCode::BAD_REQUEST);
    let start = send("login?redirect_uri=/studio","").await;
    assert_eq!(start.status(),StatusCode::FOUND);
    let url = Url::parse(start.headers()[header::LOCATION].to_str()?)?;
    let params = url.query_pairs().collect::<std::collections::HashMap<_,_>>();
    assert_eq!(params["code_challenge_method"],"S256");
    let challenge = params["code_challenge"].to_string();
    let router = Router::new().route("/token",post(move |body:String| async move {
        use base64::{Engine,engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest,Sha256};
        let fields = form_urlencoded::parse(body.as_bytes()).collect::<std::collections::HashMap<_,_>>();
        assert_eq!(URL_SAFE_NO_PAD.encode(Sha256::digest(fields["code_verifier"].as_bytes())),challenge);
        if fields["code"] != "issued" {
            return (StatusCode::BAD_REQUEST, Json(json!({})));
        }
        (StatusCode::OK, Json(json!({"access_token":"provider-token"})))
    })).route("/profile",get(|headers:axum::http::HeaderMap| async move {
        assert_eq!(headers[header::AUTHORIZATION],"Bearer provider-token");
        Json(json!({"sub":"person"}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener,router).await });
    let path = format!("callback?code=issued&state={}",params["state"]);
    assert_eq!(send(&path,"").await.status(),StatusCode::BAD_REQUEST);
    let bad = format!("callback?code=bad&state={}",params["state"]);
    assert_eq!(send(&bad,cookie(&start)).await.status(),StatusCode::BAD_GATEWAY);
    let success = send(&path,cookie(&start)).await;
    assert_eq!(success.status(),StatusCode::FOUND);
    assert_eq!(success.headers()[header::LOCATION],"https://studio.example/studio");
    let token = cookie(&success).strip_prefix("scarlett_session=").unwrap();
    assert!(CredentialStore::new(lab.pool.clone()).authenticate_session(token,Timestamp::now()).await.is_ok());
    assert_eq!(send(&path,cookie(&start)).await.status(),StatusCode::BAD_REQUEST);
    server.abort();
    lab.finish().await
}
