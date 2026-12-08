//! Byte-equal checks of the native registry refresh against files recorded from the shipped `@mastra/core` refresh
//! (mastra-contracts/tests/fixtures/provider_registry/record-original.mjs), served by a local HTTP fixture server.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use dev::provider_registry_sync::load;
use dev::provider_registry_sync::{
    MastraConfig, Outcome, StoredRefresh, SyncError, Targets, Upstreams, auto_refresh_enabled,
    package_root, read_refresh_time, run_auto_refresh, sync_once,
};

type TestResult = Result<(), Box<dyn Error>>;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../mastra-contracts/tests/fixtures/provider_registry")
}

#[derive(Clone)]
struct Served {
    status: StatusCode,
    body: Arc<Vec<u8>>,
    hits: Arc<AtomicUsize>,
    label: &'static str,
    /// Every request in arrival order across all servers that share this log.
    log: Arc<Mutex<Vec<(&'static str, Instant)>>>,
}

impl Served {
    fn ok(body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::OK,
            body: Arc::new(body),
            hits: Arc::new(AtomicUsize::new(0)),
            label: "",
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn respond(&self) -> (StatusCode, Vec<u8>) {
        self.hits.fetch_add(1, Ordering::SeqCst);
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((self.label, Instant::now()));
        (self.status, self.body.to_vec())
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

fn route(served: Served) -> impl Fn() -> std::future::Ready<(StatusCode, Vec<u8>)> + Clone {
    move || std::future::ready(served.respond())
}

/// Starts the fixture server on the three upstream routes and returns the address it listens on.
async fn start(
    models: Served,
    netlify: Served,
    mastra: Served,
) -> Result<std::net::SocketAddr, Box<dyn Error>> {
    let app = Router::new()
        .route("/models-dev", get(route(models)))
        .route("/netlify", get(route(netlify)))
        .route("/mastra/v1/models", get(route(mastra)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(addr)
}

/// Upstream URLs that point at the fixture server, with the Mastra gateway disabled.
async fn serve(models: Served, netlify: Served) -> Result<Upstreams, Box<dyn Error>> {
    let addr = start(models, netlify, Served::ok(Vec::new())).await?;
    Ok(Upstreams {
        models_dev_url: format!("http://{addr}/models-dev"),
        netlify_url: format!("http://{addr}/netlify"),
        mastra: None,
    })
}

/// Like [`serve`], with the Mastra gateway enabled by `key` and `version` against the fixture server.
async fn serve_with_mastra(
    models: Served,
    netlify: Served,
    mastra: Served,
    key: &str,
    version: Option<&str>,
) -> Result<Upstreams, Box<dyn Error>> {
    let addr = start(models, netlify, mastra).await?;
    Ok(Upstreams {
        models_dev_url: format!("http://{addr}/models-dev"),
        netlify_url: format!("http://{addr}/netlify"),
        mastra: Some(MastraConfig {
            key: key.to_owned(),
            version: version.map(str::to_owned),
            base_url: Some(format!("http://{addr}/mastra")),
        }),
    })
}

fn fixture_upstreams_body() -> Result<(Vec<u8>, Vec<u8>), std::io::Error> {
    Ok((
        std::fs::read(fixtures().join("models-dev-api.json"))?,
        std::fs::read(fixtures().join("netlify-providers.json"))?,
    ))
}

fn targets(root: &Path) -> Targets {
    Targets {
        global_json: root.join("global/provider-registry.json"),
        global_types: root.join("global/provider-types.generated.d.ts"),
        dist_json: root.join("dist/provider-registry.json"),
        dist_types: root.join("dist/llm/model/provider-types.generated.d.ts"),
        refresh_time: root.join("global/gateway-refresh-time"),
        registry_candidates: load::candidate_paths(root, root),
    }
}

fn expected(name: &str) -> Result<Vec<u8>, std::io::Error> {
    expected_in("expected", name)
}

fn expected_in(set: &str, name: &str) -> Result<Vec<u8>, std::io::Error> {
    std::fs::read(fixtures().join(set).join(name))
}

/// Every file in `dir` must equal the recorded capability file of the same name, and no file may be missing or extra.
fn assert_capabilities_match(dir: &Path, set: &str) -> TestResult {
    let recorded = fixtures().join(set).join("capabilities");
    let mut recorded_names: Vec<String> = std::fs::read_dir(&recorded)?
        .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    let mut actual_names: Vec<String> = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    recorded_names.sort();
    actual_names.sort();
    assert_eq!(actual_names, recorded_names);
    for name in &recorded_names {
        assert_eq!(
            std::fs::read(dir.join(name))?,
            std::fs::read(recorded.join(name))?,
            "capability {name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sync_writes_the_recorded_original_files_byte_for_byte() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let upstreams = serve(Served::ok(models_body), Served::ok(netlify_body)).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(
        outcome,
        Outcome::Written {
            refresh_time_saved: true
        }
    );
    let global = expected("global-provider-registry.json")?;
    let dist = expected("dist-provider-registry.json")?;
    let types = expected("provider-types.generated.d.ts")?;
    assert_eq!(std::fs::read(&targets.global_json)?, global);
    assert_eq!(std::fs::read(&targets.global_types)?, types);
    assert_eq!(std::fs::read(&targets.dist_json)?, dist);
    assert_eq!(std::fs::read(&targets.dist_types)?, types);
    assert_capabilities_match(
        &targets.global_json.with_file_name("capabilities"),
        "expected",
    )?;
    assert_capabilities_match(
        &targets.dist_json.with_file_name("capabilities"),
        "expected",
    )?;
    Ok(())
}

#[tokio::test]
async fn sync_stamps_the_refresh_time_as_bare_milliseconds() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let upstreams = serve(Served::ok(models_body), Served::ok(netlify_body)).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    let raw = std::fs::read_to_string(&targets.refresh_time)?;
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let stamped: u128 = raw.parse()?;
    assert!(
        now_ms.abs_diff(stamped) < 60_000,
        "stamp {stamped} is not near now {now_ms}"
    );
    assert_eq!(
        raw,
        stamped.to_string(),
        "stamp must be bare digits with no newline"
    );
    Ok(())
}

#[tokio::test]
async fn failed_gateway_retries_three_times_and_writes_nothing() -> TestResult {
    let (_, netlify_body) = fixture_upstreams_body()?;
    let models = Served {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        ..Served::ok(Vec::new())
    };
    let netlify = Served::ok(netlify_body);
    let upstreams = serve(models.clone(), netlify).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(outcome, Outcome::SkippedGatewayFailed);
    assert_eq!(models.hits(), 3);
    assert!(!targets.global_json.exists());
    assert!(!targets.dist_json.exists());
    assert_eq!(
        read_refresh_time(&targets.refresh_time).await,
        StoredRefresh::Missing
    );
    Ok(())
}

/// The shipped `fetchProvidersFromGateways` runs gateways one after another and retries a failing gateway three times
/// (1 s, then 2 s apart) before moving on. The recording from record-gateway-timing.mjs pins that order and spacing;
/// native must issue the same requests in the same order, at the same offsets.
#[tokio::test]
async fn failing_gateway_is_retried_then_the_next_gateway_is_requested() -> TestResult {
    const TOLERANCE_MS: i64 = 250;
    let recorded: serde_json::Value =
        serde_json::from_slice(&expected("gateway-request-timing.json")?)?;
    let recorded = recorded["requests"].as_array().ok_or("requests array")?;
    let (_, netlify_body) = fixture_upstreams_body()?;
    let log = Arc::new(Mutex::new(Vec::new()));
    let models = Served {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        label: "models.dev",
        log: Arc::clone(&log),
        ..Served::ok(Vec::new())
    };
    let netlify = Served {
        label: "netlify",
        log: Arc::clone(&log),
        ..Served::ok(netlify_body)
    };
    let upstreams = serve(models, netlify).await?;
    let dir = tempfile::tempdir()?;
    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets(dir.path())).await?;
    assert_eq!(outcome, Outcome::SkippedGatewayFailed);

    let seen = log.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(seen.len(), recorded.len(), "request count");
    let Some(&(_, start)) = seen.first() else {
        return Err("no upstream requests".into());
    };
    for ((label, at), want) in seen.iter().zip(recorded) {
        assert_eq!(Some(*label), want["gateway"].as_str(), "gateway order");
        let offset = i64::try_from(at.duration_since(start).as_millis()).unwrap_or(i64::MAX);
        let recorded_ms = want["offset_ms"].as_i64().ok_or("offset_ms")?;
        assert!(
            (offset - recorded_ms).abs() <= TOLERANCE_MS,
            "{label} at {offset} ms, recorded {recorded_ms} ms"
        );
    }
    Ok(())
}

#[tokio::test]
async fn transform_failure_is_retried_then_skips_the_whole_write() -> TestResult {
    let (_, netlify_body) = fixture_upstreams_body()?;
    let models = Served::ok(b"null".to_vec());
    let upstreams = serve(models.clone(), Served::ok(netlify_body)).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(outcome, Outcome::SkippedGatewayFailed);
    assert_eq!(models.hits(), 3);
    assert!(!targets.global_json.exists());
    Ok(())
}

#[tokio::test]
async fn dist_write_failure_propagates_and_skips_the_stamp() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let upstreams = serve(Served::ok(models_body), Served::ok(netlify_body)).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());
    // `dist` is a file, so the dist directory cannot be created.
    std::fs::write(dir.path().join("dist"), b"blocked")?;

    let result = sync_once(&reqwest::Client::new(), &upstreams, &targets).await;

    assert!(matches!(result, Err(SyncError::DistWrite(_))));
    assert!(
        targets.global_json.exists(),
        "the global cache write still happens before the dist failure"
    );
    assert_eq!(
        read_refresh_time(&targets.refresh_time).await,
        StoredRefresh::Missing
    );
    Ok(())
}

#[tokio::test]
async fn unwritable_stamp_reports_unsaved_and_stops_auto_refresh_later() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let upstreams = serve(Served::ok(models_body), Served::ok(netlify_body)).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());
    // The stamp path is a directory, so the stamp cannot be written and later reads fail.
    std::fs::create_dir_all(&targets.refresh_time)?;

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(
        outcome,
        Outcome::Written {
            refresh_time_saved: false
        }
    );
    assert_eq!(
        read_refresh_time(&targets.refresh_time).await,
        StoredRefresh::ReadFailed
    );
    Ok(())
}

#[tokio::test]
async fn auto_refresh_runs_an_initial_sync_when_no_stamp_exists() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let upstreams = serve(Served::ok(models_body), Served::ok(netlify_body)).await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());
    let written = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&written);
    let client = reqwest::Client::new();
    let task = tokio::spawn(async move {
        run_auto_refresh(
            &client,
            &upstreams,
            &targets,
            Duration::from_secs(3600),
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await;
    });

    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while written.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    task.abort();

    waited?;
    assert!(written.load(Ordering::SeqCst) >= 1);
    Ok(())
}

#[tokio::test]
async fn auto_refresh_does_not_sync_on_an_unparseable_stamp() -> TestResult {
    // Recorded from the shipped reader: `new Date(parseInt(ts, 10))` is an Invalid Date for these, `!lastRefresh`
    // is false and `NaN > intervalMs` is false, so `startAutoRefresh` (provider-registry-B9YvVrng.js:25284-25287) does not sync.
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let models = Served::ok(models_body);
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join("global"))?;
    for stamp in ["not-a-time", "8640000000000001", "99999999999999999999"] {
        let upstreams = serve(models.clone(), Served::ok(netlify_body.clone())).await?;
        let targets = targets(dir.path());
        std::fs::write(&targets.refresh_time, stamp)?;
        let client = reqwest::Client::new();
        let task = tokio::spawn(async move {
            run_auto_refresh(
                &client,
                &upstreams,
                &targets,
                Duration::from_secs(3600),
                || {},
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        task.abort();
        assert_eq!(models.hits(), 0, "stamp {stamp:?} must not sync");
    }
    Ok(())
}

#[tokio::test]
async fn stored_stamp_parses_like_parse_int() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("stamp");
    // Recorded by running the shipped `getLastRefreshTimeFromDisk` (provider-registry-B9YvVrng.js:24780-24790)
    // on each stamp: `new Date(parseInt(ts, 10))` is an Invalid Date for anything past ±8.64e15 ms.
    let cases: [(&str, StoredRefresh); 9] = [
        ("1700000000000", StoredRefresh::At(1_700_000_000_000)),
        ("  -5\n", StoredRefresh::At(-5)),
        ("123abc", StoredRefresh::At(123)),
        (" 42\n", StoredRefresh::At(42)),
        ("8640000000000000", StoredRefresh::At(8_640_000_000_000_000)),
        ("8640000000000001", StoredRefresh::Invalid),
        ("9999999999999999", StoredRefresh::Invalid),
        ("abc", StoredRefresh::Invalid),
        ("", StoredRefresh::Invalid),
    ];
    for (text, expected) in cases {
        std::fs::write(&path, text)?;
        assert_eq!(read_refresh_time(&path).await, expected, "stamp {text:?}");
    }
    Ok(())
}

/// `getPackageRoot()` finds the nearest `node_modules/@mastra/core` above the start directory.
#[test]
fn package_root_finds_the_nearest_installed_core_above_the_start() -> TestResult {
    let dir = tempfile::tempdir()?;
    let core = dir.path().join("node_modules/@mastra/core");
    std::fs::create_dir_all(&core)?;
    std::fs::write(core.join("package.json"), r#"{"name":"@mastra/core"}"#)?;
    let start = dir.path().join("app/deep");
    std::fs::create_dir_all(&start)?;
    assert_eq!(package_root(&start), core);
    Ok(())
}

/// Node fails to resolve `@mastra/core/package.json` when `exports` does not expose that subpath, so the original uses the cwd.
#[test]
fn package_root_falls_back_to_cwd_when_exports_hide_package_json() -> TestResult {
    let dir = tempfile::tempdir()?;
    let core = dir.path().join("node_modules/@mastra/core");
    std::fs::create_dir_all(&core)?;
    std::fs::write(
        core.join("package.json"),
        r#"{"name":"@mastra/core","exports":{".":"./dist/index.js"}}"#,
    )?;
    assert_eq!(package_root(dir.path()), std::env::current_dir()?);
    Ok(())
}

#[test]
fn auto_refresh_gate_matches_the_original_environment_rules() {
    assert!(
        auto_refresh_enabled(None, None, Some("1")),
        "dev enables it by default"
    );
    assert!(
        !auto_refresh_enabled(None, None, None),
        "production does not"
    );
    assert!(
        !auto_refresh_enabled(None, Some("false"), Some("true")),
        "AUTO=false wins over dev"
    );
    assert!(
        !auto_refresh_enabled(None, Some("true"), None),
        "AUTO=true alone does nothing outside dev"
    );
    assert!(
        !auto_refresh_enabled(Some("1"), Some("true"), Some("true")),
        "offline wins over everything"
    );
}

#[tokio::test]
async fn sync_writes_the_recorded_mastra_v2_files_byte_for_byte() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let mastra = Served::ok(std::fs::read(fixtures().join("gateway-models-v2.json"))?);
    let upstreams = serve_with_mastra(
        Served::ok(models_body),
        Served::ok(netlify_body),
        mastra.clone(),
        "msk-gateway-test",
        None,
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(
        outcome,
        Outcome::Written {
            refresh_time_saved: true
        }
    );
    assert_eq!(mastra.hits(), 1);
    let types = expected_in("expected-mastra-v2", "provider-types.generated.d.ts")?;
    assert_eq!(
        std::fs::read(&targets.global_json)?,
        expected_in("expected-mastra-v2", "global-provider-registry.json")?
    );
    assert_eq!(std::fs::read(&targets.global_types)?, types);
    assert_eq!(
        std::fs::read(&targets.dist_json)?,
        expected_in("expected-mastra-v2", "dist-provider-registry.json")?
    );
    assert_eq!(std::fs::read(&targets.dist_types)?, types);
    assert_capabilities_match(
        &targets.global_json.with_file_name("capabilities"),
        "expected-mastra-v2",
    )?;
    assert_capabilities_match(
        &targets.dist_json.with_file_name("capabilities"),
        "expected-mastra-v2",
    )?;
    Ok(())
}

#[tokio::test]
async fn sync_writes_the_recorded_mastra_v1_files_byte_for_byte_without_a_gateway_request()
-> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let mastra = Served::ok(Vec::new());
    let upstreams = serve_with_mastra(
        Served::ok(models_body),
        Served::ok(netlify_body),
        mastra.clone(),
        "sk-test",
        None,
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(
        outcome,
        Outcome::Written {
            refresh_time_saved: true
        }
    );
    assert_eq!(mastra.hits(), 0);
    let types = expected_in("expected-mastra-v1", "provider-types.generated.d.ts")?;
    assert_eq!(
        std::fs::read(&targets.global_json)?,
        expected_in("expected-mastra-v1", "global-provider-registry.json")?
    );
    assert_eq!(std::fs::read(&targets.global_types)?, types);
    assert_eq!(
        std::fs::read(&targets.dist_json)?,
        expected_in("expected-mastra-v1", "dist-provider-registry.json")?
    );
    assert_eq!(std::fs::read(&targets.dist_types)?, types);
    assert_capabilities_match(
        &targets.global_json.with_file_name("capabilities"),
        "expected-mastra-v1",
    )?;
    assert_capabilities_match(
        &targets.dist_json.with_file_name("capabilities"),
        "expected-mastra-v1",
    )?;
    Ok(())
}

#[tokio::test]
async fn failed_mastra_gateway_retries_three_times_and_writes_nothing() -> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let mastra = Served {
        status: StatusCode::UNAUTHORIZED,
        ..Served::ok(Vec::new())
    };
    let upstreams = serve_with_mastra(
        Served::ok(models_body),
        Served::ok(netlify_body),
        mastra.clone(),
        "msk-gateway-test",
        None,
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());

    let outcome = sync_once(&reqwest::Client::new(), &upstreams, &targets).await?;

    assert_eq!(outcome, Outcome::SkippedGatewayFailed);
    assert_eq!(mastra.hits(), 3);
    assert!(!targets.global_json.exists());
    assert!(!targets.dist_json.exists());
    Ok(())
}

#[tokio::test]
async fn v1_mastra_models_follow_the_openrouter_models_of_the_registry_written_by_the_previous_refresh()
-> TestResult {
    let (models_body, netlify_body) = fixture_upstreams_body()?;
    let mut models: serde_json::Value = serde_json::from_slice(&models_body)?;
    models["openrouter"] = serde_json::json!({
        "name": "OpenRouter",
        "api": "https://openrouter.example/v1",
        "env": ["OPENROUTER_API_KEY"],
        "doc": "https://openrouter.example/docs",
        "models": { "new-model": { "release_date": "2025-03-04" } }
    });
    let models_body = serde_json::to_vec(&models)?;
    let upstreams = serve_with_mastra(
        Served::ok(models_body),
        Served::ok(netlify_body),
        Served::ok(Vec::new()),
        "sk-test",
        None,
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let targets = targets(dir.path());
    let client = reqwest::Client::new();
    let read_dist = || -> Result<serde_json::Value, Box<dyn Error>> {
        Ok(serde_json::from_slice(&std::fs::read(&targets.dist_json)?)?)
    };

    let first = sync_once(&client, &upstreams, &targets).await?;
    assert!(matches!(first, Outcome::Written { .. }));
    assert_eq!(
        read_dist()?["providers"]["openrouter"]["models"],
        serde_json::json!(["new-model"])
    );
    assert_eq!(
        read_dist()?["providers"]["mastra"]["models"],
        serde_json::from_slice::<serde_json::Value>(&expected_in(
            "expected-mastra-v1",
            "dist-provider-registry.json"
        )?)?["providers"]["mastra"]["models"],
        "the first refresh has no written registry to read, so it uses the compiled list"
    );

    let second = sync_once(&client, &upstreams, &targets).await?;
    assert!(matches!(second, Outcome::Written { .. }));
    assert_eq!(
        read_dist()?["providers"]["mastra"]["models"],
        serde_json::json!(["new-model"])
    );
    Ok(())
}

#[test]
fn corrupt_first_candidate_is_deleted_and_loading_stops() -> TestResult {
    let dir = tempfile::tempdir()?;
    let dist = dir.path().join("dist.json");
    let src = dir.path().join("src.json");
    std::fs::write(&dist, "not json")?;
    std::fs::write(&src, r#"{"providers":{"openrouter":{"models":["a/b"]}}}"#)?;

    assert!(load::load_registry(&[dist.clone(), src]).is_none());
    assert!(!dist.exists(), "a SyntaxError deletes the corrupt file");
    Ok(())
}

#[test]
fn missing_candidate_falls_through_to_the_next_readable_one() -> TestResult {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("src.json");
    std::fs::write(&src, r#"{"providers":{"openrouter":{"models":["a/b"]}}}"#)?;

    let loaded = load::load_registry(&[dir.path().join("missing.json"), src]);
    assert_eq!(
        loaded
            .as_ref()
            .and_then(|value| value.pointer("/providers/openrouter/models/0")),
        Some(&serde_json::json!("a/b"))
    );
    Ok(())
}

#[test]
fn first_valid_candidate_wins_over_later_ones() -> TestResult {
    let dir = tempfile::tempdir()?;
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.json");
    std::fs::write(
        &first,
        r#"{"providers":{"openrouter":{"models":["first/x"]}}}"#,
    )?;
    std::fs::write(
        &second,
        r#"{"providers":{"openrouter":{"models":["second/y"]}}}"#,
    )?;

    let loaded = load::load_registry(&[first, second]);
    assert_eq!(
        loaded
            .as_ref()
            .and_then(|value| value.pointer("/providers/openrouter/models/0")),
        Some(&serde_json::json!("first/x"))
    );
    Ok(())
}
