//! Title completion is keyed by the principal's own saved credential. A local fake provider
//! captures the wire, so the test proves the key, model and ordered prompt arrive, and that
//! org-shared and deployment credentials are refused before any request is made.

use std::collections::HashMap;
use std::error::Error;
use std::time::Duration;

use factory_turn::FactoryError;
use factory_turn::complete_text::complete_text;
use factory_turn::ports::CredentialScope;
use factory_turn::provider_ids::get_auth_provider_id;
use factory_turn::provider_resolution::{
    CredentialRows, ResolveError, StoredCredential, resolve_provider,
};
use factory_turn::rig_boundary::{Speaker, Turn};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const ORG: &str = "org_a";
const ALICE: &str = "user_alice";
const MODEL_ID: &str = "title-model";
const REPLY: &str = r#"{"choices":[{"message":{"content":"Login fix"}}]}"#;

/// Rows keyed by `(org, owner_user_id or None for the org row, provider)`.
#[derive(Default)]
struct Table {
    rows: HashMap<(String, Option<String>, String), StoredCredential>,
}

impl Table {
    fn put(mut self, owner: Option<&str>, provider: &str, key: &str) -> Self {
        self.rows.insert(
            (ORG.to_owned(), owner.map(str::to_owned), provider.to_owned()),
            StoredCredential::ApiKey { key: key.into() },
        );
        self
    }
}

impl CredentialRows for Table {
    fn get(
        &self,
        org_id: &str,
        owner_user_id: Option<&str>,
        provider: &str,
    ) -> Result<Option<StoredCredential>, FactoryError> {
        Ok(self
            .rows
            .get(&(org_id.to_owned(), owner_user_id.map(str::to_owned), provider.to_owned()))
            .cloned())
    }
}

/// The `mastra` model's credential row is stored under the auth provider id, as production does.
fn mastra_row() -> String {
    get_auth_provider_id("mastra").to_owned()
}

/// Serves one HTTP request and returns its raw bytes (headers and body).
async fn serve_once(listener: TcpListener) -> Result<Vec<u8>, Box<dyn Error + Send + Sync>> {
    let (mut socket, _) = listener.accept().await?;
    let mut seen = Vec::new();
    let mut buf = vec![0u8; 8192];
    let header_end = loop {
        if let Some(at) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let n = socket.read(&mut buf).await?;
        if n == 0 {
            return Err("client closed before sending headers".into());
        }
        seen.extend_from_slice(&buf[..n]);
    };
    let headers = String::from_utf8_lossy(&seen[..header_end]).to_ascii_lowercase();
    let length = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while seen.len() < header_end + length {
        let n = socket.read(&mut buf).await?;
        if n == 0 {
            return Err("client closed before sending body".into());
        }
        seen.extend_from_slice(&buf[..n]);
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{REPLY}",
        REPLY.len()
    );
    socket.write_all(response.as_bytes()).await?;
    Ok(seen)
}

#[tokio::test]
async fn a_personal_key_and_ordered_prompt_reach_the_provider_wire() -> TestResult {
    timeout(Duration::from_secs(5), check_personal_wire()).await?
}

async fn check_personal_wire() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(serve_once(listener));

    let table = Table::default().put(Some(ALICE), &mastra_row(), "alice-personal");
    let resolved = resolve_provider(
        &table,
        &[],
        ORG,
        ALICE,
        CredentialScope::User,
        &format!("mastra/{MODEL_ID}"),
    )?;
    let key = resolved.personal_api_key(ALICE)?;
    assert!(!format!("{key:?}").contains("alice-personal"), "Debug must redact the key");

    let system = ["Name this session."];
    let user = ["Fix the login bug"];
    let turns = [
        Turn { speaker: Speaker::System, parts: &system },
        Turn { speaker: Speaker::User, parts: &user },
    ];
    let text = complete_text("mastra", MODEL_ID, key, Some(base.as_str()), &turns).await?;
    assert_eq!(text, "Login fix");

    let raw = String::from_utf8(server.await??)?;
    let (head, body) = raw.split_once("\r\n\r\n").ok_or("no header terminator")?;
    assert!(
        head.to_ascii_lowercase().contains("authorization: bearer alice-personal"),
        "the personal key must authenticate the request"
    );
    let body: serde_json::Value = serde_json::from_str(body)?;
    assert_eq!(body["model"], MODEL_ID);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][0]["content"][0]["text"], "Name this session.");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(body["messages"][1]["content"], "Fix the login bug");
    Ok(())
}

#[test]
fn an_org_shared_key_is_refused_as_a_personal_title_key() -> TestResult {
    let table = Table::default().put(None, &mastra_row(), "org-shared");
    let resolved = resolve_provider(
        &table,
        &[],
        ORG,
        ALICE,
        CredentialScope::Factory,
        &format!("mastra/{MODEL_ID}"),
    )?;

    let refused = resolved.personal_api_key(ALICE).err();
    assert!(matches!(refused, Some(ResolveError::NotPersonal { .. })), "{refused:?}");
    Ok(())
}

#[test]
fn a_deployment_credential_is_refused_as_a_personal_title_key() -> TestResult {
    let table = Table::default();
    let resolved = resolve_provider(
        &table,
        &["mastra"],
        ORG,
        ALICE,
        CredentialScope::User,
        &format!("mastra/{MODEL_ID}"),
    )?;

    let refused = resolved.personal_api_key(ALICE).err();
    assert!(matches!(refused, Some(ResolveError::NotPersonal { .. })), "{refused:?}");
    Ok(())
}
