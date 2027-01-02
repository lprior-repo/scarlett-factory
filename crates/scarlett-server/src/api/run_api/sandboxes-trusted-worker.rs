//! Trusted-worker `RemoteLauncher` adapter.
//!
//! Enabled only when the operator sets `SCARLETT_WORKER_API_URL` (and the
//! transient `SCARLETT_WORKER_TOKEN`). Tenant, run, attempt generation and
//! expiry are derived solely from the authoritative persisted lease
//! (`flow.run` running + `flow.step` running with `claim_until`), revalidated
//! before every worker-API call. The issued per-run worker credential expires
//! at `min(claim_until, now + 5 minutes)` and is revoked on cancel, kill,
//! completion or any failure path that leaves the call. Tokens are never
//! persisted, put in command environments, or logged. A configured but
//! invalid endpoint fails closed instead of falling back to the host driver.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use chrono::{DateTime, Utc};
use jiff::Timestamp;
use scarlett_runtime::flow::steps::remote::{
    RemoteCommand, RemoteFailure, RemoteLauncher, RemoteOutcome, TRUSTED_WORKER_MAX_TTL,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::units::contract::principal::CredentialError;
use crate::units::contract::{CredentialKind, CredentialStore, IssueCredential};

const ENV_URL: &str = "SCARLETT_WORKER_API_URL";
const ENV_TOKEN: &str = "SCARLETT_WORKER_TOKEN";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkerLease {
    pub org: String,
    pub project_id: Uuid,
    pub execution: i32,
    pub firing: i64,
    pub attempt: i32,
    pub claim_no: i64,
    pub claim_until: Timestamp,
}

#[derive(Clone, Debug)]
struct WorkerEndpoint {
    scheme: String,
    host: String,
    port: u16,
    base_path: String,
}

#[derive(Debug)]
pub(crate) struct TrustedWorkerLauncher {
    pool: PgPool,
    endpoint: WorkerEndpoint,
    operator_token: String,
}

#[derive(Serialize)]
struct ExecRequest {
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    claim_no: i64,
    program: String,
    args: Vec<String>,
    cwd: Option<String>,
    environment: std::collections::BTreeMap<String, String>,
    deadline_ms: u64,
    output_limit: usize,
}

#[derive(Deserialize)]
struct ExecResponse {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
}

impl TrustedWorkerLauncher {
    /// `None` when unconfigured (driver path applies). `Some(Err)` when
    /// configured but invalid: callers must fail closed.
    pub(crate) fn from_environment(pool: PgPool) -> Result<Option<Self>, RemoteFailure> {
        let Ok(raw_url) = std::env::var(ENV_URL) else {
            return Ok(None);
        };
        let endpoint = parse_endpoint(raw_url.trim())
            .map_err(|_| RemoteFailure::Permanent("trusted worker endpoint is invalid"))?;
        let operator_token = std::env::var(ENV_TOKEN)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or(RemoteFailure::Permanent(
                "trusted worker token is missing",
            ))?;
        Ok(Some(Self {
            pool,
            endpoint,
            operator_token,
        }))
    }

    async fn lease(&self, run_id: Uuid) -> Result<WorkerLease, RemoteFailure> {
        type Row = (String, String, i32, i64, i32, i64, DateTime<Utc>);
        let rows = sqlx::query_as::<_, Row>(
            "SELECT DISTINCT m.org, m.project_id, s.execution, s.firing, s.attempt, \
             s.claim_no, s.claim_until \
             FROM public.scarlett_api_runs m \
             JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id \
             JOIN flow.step s ON s.run_id = f.run_id \
             WHERE m.run_id = $1 AND f.status = 'running' AND s.state = 'running' \
               AND s.claim_until IS NOT NULL AND s.claim_until > now() \
               AND s.claim_no > 0",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| RemoteFailure::Retry)?;
        if rows.len() != 1 {
            return Err(RemoteFailure::Permanent("active worker lease is not unique"));
        }
        let (org, project, execution, firing, attempt, claim_no, until) =
            rows.into_iter().next().ok_or(RemoteFailure::RunEnded)?;
        Ok(WorkerLease {
            org,
            project_id: Uuid::parse_str(&project)
                .map_err(|_| RemoteFailure::Permanent("active worker lease project is invalid"))?,
            execution,
            firing,
            attempt,
            claim_no,
            claim_until: Timestamp::new(until.timestamp(), until.timestamp_subsec_nanos().cast_signed())
                .map_err(|_| RemoteFailure::Permanent("active worker lease expiry is invalid"))?,
        })
    }

    async fn launch_inner(
        &self,
        command: RemoteCommand,
    ) -> Result<RemoteOutcome, RemoteFailure> {
        if command.cancel.is_cancelled() {
            return Err(RemoteFailure::Cancelled);
        }
        if command.kill.is_cancelled() {
            return Err(RemoteFailure::Killed);
        }
        let lease = self.lease(command.run_id).await?;
        let now = Timestamp::now();
        let expires_at = std::cmp::min(lease.claim_until, now + TRUSTED_WORKER_MAX_TTL);
        if expires_at <= now {
            return Err(RemoteFailure::Permanent("active worker lease has expired"));
        }
        let issued = CredentialStore::new(self.pool.clone())
            .issue(IssueCredential {
                kind: CredentialKind::Worker,
                org_id: &lease.org,
                user_id: &format!("worker:{}", command.run_id),
                project_ids: &[lease.project_id],
                default_project_id: Some(lease.project_id),
                run_id: Some(command.run_id),
                sandbox_inventory: false,
                run_tools: false,
                expires_at,
                now,
            })
            .await
            .map_err(issue_failure)?;
        // Revalidate: a stale claim must never reach the worker API.
        let current = self.lease(command.run_id).await;
        match current {
            Ok(current) if current == lease => {}
            Ok(_) => {
                self.revoke_quiet(&issued, &lease.org).await;
                return Err(RemoteFailure::Permanent("active worker lease changed"));
            }
            Err(failure) => {
                self.revoke_quiet(&issued, &lease.org).await;
                return Err(failure);
            }
        }
        if command.cancel.is_cancelled() {
            self.revoke_quiet(&issued, &lease.org).await;
            return Err(RemoteFailure::Cancelled);
        }
        if command.kill.is_cancelled() {
            self.revoke_quiet(&issued, &lease.org).await;
            return Err(RemoteFailure::Killed);
        }
        let request = ExecRequest {
            run_id: command.run_id,
            execution: lease.execution,
            firing: lease.firing,
            attempt: lease.attempt,
            claim_no: lease.claim_no,
            program: command.program,
            args: command.args,
            cwd: command.cwd,
            environment: command.environment,
            deadline_ms: command.deadline.as_millis() as u64,
            output_limit: command.output_limit,
        };
        let result = self
            .execute(request, &issued.token, command.deadline)
            .await;
        // Revoke on exit/cancel/failure alike; expiry is the backstop.
        self.revoke_quiet(&issued, &lease.org).await;
        result
    }

    async fn revoke_quiet(&self, issued: &crate::units::contract::IssuedCredential, org: &str) {
        let _ = CredentialStore::new(self.pool.clone())
            .revoke(issued.id, org, Timestamp::now())
            .await;
    }

    async fn execute(
        &self,
        request: ExecRequest,
        worker_token: &str,
        deadline: Duration,
    ) -> Result<RemoteOutcome, RemoteFailure> {
        use http_body_util::Full;
        use hyper::body::Bytes;
        use hyper::client::conn::http1::handshake;
        use hyper::{Request, StatusCode};
        use tokio::net::TcpStream;

        let body = serde_json::to_vec(&request)
            .map_err(|_| RemoteFailure::Permanent("worker request encoding failed"))?;
        let stream = TcpStream::connect((self.endpoint.host.as_str(), self.endpoint.port))
            .await
            .map_err(|_| RemoteFailure::Retry)?;
        let (mut sender, conn) = handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .map_err(|_| RemoteFailure::Retry)?;
        scarlett_runtime::background::spawn(async move { if conn.await.is_err() { tracing::warn!("Worker connection failed"); } });
        let path = format!("{}/v1/exec", self.endpoint.base_path);
        let req = Request::builder()
            .method("POST")
            .uri(uri(&self.endpoint, &path))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {worker_token}"))
            .header("x-scarlett-operator-token", &self.operator_token)
            .header("content-length", body.len().to_string())
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| RemoteFailure::Permanent("worker request build failed"))?;
        let until = tokio::time::Instant::now() + deadline;
        let response = tokio::time::timeout_at(until, sender.send_request(req))
            .await
            .map_err(|_| RemoteFailure::TimedOut)?
            .map_err(|_| RemoteFailure::Retry)?;
        if response.status() != StatusCode::OK {
            return Err(RemoteFailure::Retry);
        }
        let bytes = tokio::time::timeout_at(
            until,
            collect_worker_response(response.into_body(), request.output_limit),
        )
        .await
        .map_err(|_| RemoteFailure::TimedOut)??;
        let parsed: ExecResponse = serde_json::from_slice(&bytes)
            .map_err(|_| RemoteFailure::Retry)?;
        let stdout = decode_base64(&parsed.stdout)
            .ok_or(RemoteFailure::Retry)?;
        let stderr = decode_base64(&parsed.stderr)
            .ok_or(RemoteFailure::Retry)?;
        if stdout.len().saturating_add(stderr.len()) > request.output_limit {
            return Err(RemoteFailure::OutputLimit);
        }
        Ok(RemoteOutcome {
            stdout,
            stderr,
            exit_code: parsed.exit_code,
        })
    }
}

async fn collect_worker_response<B>(
    body: B,
    output_limit: usize,
) -> Result<hyper::body::Bytes, RemoteFailure>
where
    B: hyper::body::Body<Data = hyper::body::Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    use http_body_util::BodyExt;
    let limit = output_limit.saturating_mul(8).saturating_add(4096);
    http_body_util::Limited::new(body, limit)
        .collect()
        .await
        .map(|body| body.to_bytes())
        .map_err(|_| RemoteFailure::OutputLimit)
}

impl RemoteLauncher for TrustedWorkerLauncher {
    fn launch<'a>(
        &'a self,
        command: RemoteCommand,
    ) -> Pin<Box<dyn Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>> {
        Box::pin(self.launch_inner(command))
    }
}

fn issue_failure(error: CredentialError) -> RemoteFailure {
    match error {
        CredentialError::Invalid => RemoteFailure::Permanent("worker credential is invalid"),
        _ => RemoteFailure::Retry,
    }
}

fn uri(endpoint: &WorkerEndpoint, path: &str) -> String {
    format!(
        "{}://{}:{}{}",
        endpoint.scheme, endpoint.host, endpoint.port, path
    )
}

fn parse_endpoint(raw: &str) -> Result<WorkerEndpoint, ()> {
    let (scheme, rest) = raw.split_once("://").ok_or(())?;
    if scheme != "http" {
        return Err(());
    }
    let (authority, path) = match rest.split_once('/') {
        Some((authority, tail)) => (authority, format!("/{tail}")),
        None => (rest, String::new()),
    };
    if authority.contains('@') || authority.contains(' ') || authority.is_empty() {
        return Err(());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            (host.to_owned(), port.parse::<u16>().map_err(|_| ())?)
        }
        _ => (authority.to_owned(), 80),
    };
    Ok(WorkerEndpoint {
        scheme: scheme.to_owned(),
        host,
        port,
        base_path: path.trim_end_matches('/').to_owned(),
    })
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().saturating_div(4) * 3);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for &byte in bytes.iter().filter(|byte| !byte.is_ascii_whitespace()) {
        let value = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parsing_rejects_non_http_and_userinfo() {
        assert!(parse_endpoint("https://worker.example").is_err());
        assert!(parse_endpoint("http://user@worker.example").is_err());
        assert!(parse_endpoint("http://worker.example:9000/base/").is_ok());
        let ep = parse_endpoint("http://worker.example").unwrap();
        assert_eq!(ep.port, 80);
        assert_eq!(ep.base_path, "");
    }

    #[tokio::test]
    async fn worker_response_collection_enforces_encoded_size_limit() {
        use http_body_util::Full;
        use hyper::body::Bytes;

        let accepted = collect_worker_response(Full::new(Bytes::from_static(b"response")), 1).await;
        assert_eq!(accepted.ok().as_deref(), Some(b"response".as_slice()));
        let oversized = collect_worker_response(Full::new(Bytes::from(vec![b'x'; 4105])), 1).await;
        assert_eq!(oversized.err(), Some(RemoteFailure::OutputLimit));
    }

    #[test]
    fn base64_decodes_round_trip_bytes() {
        assert_eq!(decode_base64("aGk=").as_deref(), Some(b"hi".as_slice()));
        assert_eq!(decode_base64("AAEC").as_deref(), Some(&[0, 1, 2][..]));
        assert!(decode_base64("no!pe").is_none());
    }

    #[test]
    fn worker_lease_identity_is_exact() {
        let a = WorkerLease {
            org: "o".into(),
            project_id: Uuid::nil(),
            execution: 1,
            firing: 2,
            attempt: 3,
            claim_no: 4,
            claim_until: Timestamp::from_second(10).unwrap(),
        };
        let mut b = a.clone();
        b.claim_no += 1;
        assert_ne!(a, b);
    }
}
