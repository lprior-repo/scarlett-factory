use super::*;
use std::io::{Read, Write};
use std::thread;
use std::time::Instant;

fn local_probe_router(fx: &Fixture) -> TestResult<Router> {
    let mut storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&fx.url);
    storage.native_features = true;
    storage.catalog_state = crate::catalog_environment::CatalogState::Uncredentialed;
    storage.pool = fx.pool.clone();
    storage.provider_check_client = rig_reqwest::reqwest::Client::builder()
        .no_proxy()
        .redirect(rig_reqwest::reqwest::redirect::Policy::none())
        .build()?;
    let providers = std::sync::Arc::new(crate::units::CustomProviders::new(
        fx.pool.clone(),
        storage.sandbox_env_key.clone(),
        false,
    ));
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    Ok(crate::units::router(
        storage,
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown),
    )
    .layer(axum::Extension(providers)))
}

#[tokio::test]
async fn custom_provider_check_projects_models_from_an_explicit_loopback_probe() -> TestResult {
    let fx = fixture().await?;
    let router = local_probe_router(&fx)?;
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let destination = listener.local_addr()?;
    assert!(destination.ip().is_loopback());
    listener.set_nonblocking(true)?;
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut stream, peer) = loop {
            match listener.accept() {
                Ok(accepted) => break accepted,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "local probe received no request",
                        ));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut request = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
            if request.len() >= 16 * 1024 {
                return Err(std::io::Error::other(
                    "request headers exceeded the test bound",
                ));
            }
            let count = stream.read(&mut chunk)?;
            if count == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "provider closed before sending request headers",
                ));
            }
            request.extend_from_slice(&chunk[..count]);
        }
        let response = br#"{"data":[{"id":" beta "},{"id":"alpha"},{"id":"beta"},{"id":"synthetic-local-probe-secret"},{"id":"ignored\u001b"}]}"#;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.len()
        );
        stream.write_all(header.as_bytes())?;
        stream.write_all(response)?;
        let request = String::from_utf8(request)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        Ok::<_, std::io::Error>((peer, request))
    });

    let secret = "synthetic-local-probe-secret";
    let (status, body) = send(
        &router,
        Method::POST,
        "/web/config/custom-providers/check",
        Some(json!({
            "url": format!("http://{destination}/v1"),
            "apiKey": secret,
            "authScheme": "x-api-key",
            "headers": [{"name": "X-Local-Probe", "value": "only-this-list-request", "secret": false}]
        })),
    )
    .await?;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["check"]["models"]["ok"], true, "{body}");
    assert_eq!(body["check"]["models"]["models"], json!(["alpha", "beta"]));
    assert!(!body.to_string().contains(secret));

    let (peer, request) = server
        .join()
        .map_err(|_| std::io::Error::other("local provider probe thread panicked"))??;
    assert!(peer.ip().is_loopback());
    let request_line = request
        .lines()
        .next()
        .ok_or("missing provider request line")?;
    assert_eq!(request_line, "GET /v1/models HTTP/1.1");
    let request = request.to_ascii_lowercase();
    assert!(request.contains("x-api-key: synthetic-local-probe-secret\r\n"));
    assert!(request.contains("x-local-probe: only-this-list-request\r\n"));
    Ok(())
}
