use std::{error::Error, time::Duration};

use rig_reqwest::reqwest::{self, Method, header};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

const BASE: &str = "http://127.0.0.1:4127";
const SESSIONS: &str = "/api/agent-controller/code/sessions";

fn database_url() -> Result<String, Box<dyn Error>> {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err("SCARLETT_PARITY_DISPOSABLE_DB=yes is required".into());
    }
    let url = std::env::var("DATABASE_URL")?;
    let parsed = url::Url::parse(&url)?;
    if !matches!(parsed.scheme(), "postgres" | "postgresql")
        || parsed.username() != "factory"
        || !matches!(parsed.password(), None | Some("factory"))
        || parsed.host_str() != Some("127.0.0.1")
        || parsed.port() != Some(54339)
        || parsed.path() != "/scarlett_rust_parity"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(
            "capture requires the 127.0.0.1:54339/scarlett_rust_parity disposable database".into(),
        );
    }
    Ok(url)
}

async fn row_snapshot(pool: &PgPool, thread_id: &str) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(json_agg(json_build_object(
            'threadId', "threadId", 'type', type, 'value', value,
            'createdAt', "createdAt", 'updatedAt', "updatedAt",
            'createdAtZ', "createdAtZ", 'updatedAtZ', "updatedAtZ"
        ) ORDER BY type), '[]'::json)
        FROM scarlett_thread_state WHERE "threadId" = $1"#,
    )
    .bind(thread_id)
    .fetch_one(pool)
    .await
}

async fn request(
    client: &reqwest::Client,
    name: &str,
    method: Method,
    path: &str,
    body: Option<&str>,
    origin: &str,
) -> Result<Value, Box<dyn Error>> {
    let mut request = client
        .request(method, format!("{BASE}{path}"))
        .header(header::ORIGIN, origin);
    if let Some(body) = body {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_owned());
    }
    let response = request.send().await?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let raw_body = response.text().await?;
    let body = serde_json::from_str(&raw_body).unwrap_or_else(|_| Value::String(raw_body.clone()));
    eprintln!("capture {name}: {status}");
    Ok(json!({
        "name": name,
        "status": status,
        "contentType": content_type,
        "body": body,
        "rawBody": raw_body,
    }))
}

async fn run() -> Result<(), Box<dyn Error>> {
    let database_url = database_url()?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut requests = Vec::new();
    let mut state_rows = serde_json::Map::new();
    let origin = BASE;

    requests.push(
        request(
            &client,
            "session-create",
            Method::POST,
            SESSIONS,
            Some(r#"{"resourceId":"local","sessionId":"state-write-live","threadId":"state-write-thread"}"#),
            origin,
        )
        .await?,
    );
    let before_set = row_snapshot(&pool, "state-write-thread").await?;
    requests.push(
        request(
            &client,
            "state-set",
            Method::PUT,
            &format!("{SESSIONS}/state-write-live/state"),
            Some(r#"{"state":{"thinkingLevel":"high","observerModelId":"synthetic/observer-before"}}"#),
            origin,
        )
        .await?,
    );
    let after_set = row_snapshot(&pool, "state-write-thread").await?;
    requests.push(
        request(
            &client,
            "state-overwrite",
            Method::PUT,
            &format!("{SESSIONS}/state-write-live/state"),
            Some(r#"{"state":{"thinkingLevel":"low"}}"#),
            origin,
        )
        .await?,
    );
    let after_overwrite = row_snapshot(&pool, "state-write-thread").await?;

    for (name, body) in [
        ("state-missing", r#"{}"#),
        ("state-null", r#"{"state":null}"#),
        ("state-boolean", r#"{"state":false}"#),
        ("state-number", r#"{"state":1}"#),
        ("state-string", r#"{"state":"x"}"#),
        ("state-array", r#"{"state":[]}"#),
        ("root-null", "null"),
        ("root-array", "[]"),
    ] {
        requests.push(
            request(
                &client,
                name,
                Method::PUT,
                &format!("{SESSIONS}/state-write-live/state"),
                Some(body),
                origin,
            )
            .await?,
        );
    }
    requests.push(
        request(
            &client,
            "state-empty-body",
            Method::PUT,
            &format!("{SESSIONS}/state-write-live/state"),
            None,
            origin,
        )
        .await?,
    );
    sqlx::query(
        r#"INSERT INTO scarlett_threads
           (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '{}'::jsonb, now(), now())
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind("state-write-unreachable")
    .bind("unreachable-synthetic")
    .bind("Unreachable synthetic")
    .execute(&pool)
    .await?;
    state_rows.insert(
        "unreachableBefore".to_owned(),
        row_snapshot(&pool, "state-write-unreachable").await?,
    );
    requests.push(
        request(
            &client,
            "state-unreachable",
            Method::PUT,
            &format!("{SESSIONS}/state-write-unreachable/state"),
            Some(r#"{"state":{"thinkingLevel":"low"}}"#),
            origin,
        )
        .await?,
    );
    state_rows.insert(
        "unreachableAfter".to_owned(),
        row_snapshot(&pool, "state-write-unreachable").await?,
    );
    requests.push(
        request(
            &client,
            "state-never-started",
            Method::PUT,
            &format!("{SESSIONS}/state-write-never-started/state"),
            Some(r#"{"state":{"thinkingLevel":"low"}}"#),
            origin,
        )
        .await?,
    );
    requests.push(
        request(
            &client,
            "state-unknown-controller",
            Method::PUT,
            "/api/agent-controller/unknown/sessions/state-write-live/state",
            Some(r#"{"state":{"thinkingLevel":"low"}}"#),
            origin,
        )
        .await?,
    );
    requests.push(
        request(
            &client,
            "state-session-scope",
            Method::PUT,
            &format!("{SESSIONS}/state-write-live/state?sessionScope=retired"),
            Some(r#"{"state":{"thinkingLevel":"low"}}"#),
            origin,
        )
        .await?,
    );
    requests.push(
        request(
            &client,
            "state-foreign-origin",
            Method::PUT,
            &format!("{SESSIONS}/state-write-live/state"),
            Some(r#"{"state":{"thinkingLevel":"low"}}"#),
            "https://foreign.example",
        )
        .await?,
    );
    state_rows.insert("beforeSet".to_owned(), before_set);
    state_rows.insert("afterSet".to_owned(), after_set);
    state_rows.insert("afterOverwrite".to_owned(), after_overwrite);
    println!(
        "{}",
        serde_json::to_string(
            &json!({ "requests": requests, "stream": null, "stateRows": state_rows })
        )?
    );
    pool.close().await;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    run().await
}
