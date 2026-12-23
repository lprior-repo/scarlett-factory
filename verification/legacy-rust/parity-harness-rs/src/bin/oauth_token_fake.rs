use std::fs::OpenOptions;
use std::io::Write;

use serde_json::{Value, json};

fn response(
    path: &str,
    body: &str,
) -> Result<(u16, &'static str, &'static str), serde_json::Error> {
    if path != "/v1/oauth/token" {
        return Ok((404, "Not Found", r#"{"error": "not_found"}"#));
    }
    if serde_json::from_str::<Value>(body)?["code"]
        .as_str()
        .unwrap_or_default()
        .starts_with("bad-code")
    {
        return Ok((400, "Bad Request", r#"{"error": "invalid_grant"}"#));
    }
    Ok((
        200,
        "OK",
        r#"{"token_type": "bearer", "access_token": "fake-access", "refresh_token": "fake-refresh", "expires_in": 3600}"#,
    ))
}

fn main() -> anyhow::Result<()> {
    use anyhow::Context;
    let log = std::env::args()
        .nth(1)
        .context("expected upstream log path")?;
    parity_harness::serve_json(|_, path, body| {
        let mut file = OpenOptions::new().create(true).append(true).open(log)?;
        writeln!(file, "{}", json!({"path":path,"body":body}))?;
        let (status, reason, output) = response(path, body)?;
        Ok((status, reason, output.into()))
    })
}

#[cfg(test)]
mod tests {
    use super::response;
    #[test]
    fn matches_token_fixture_status_and_body_cases() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            response("/v1/oauth/token", r#"{"code":"bad-code-1"}"#)?,
            (400, "Bad Request", r#"{"error": "invalid_grant"}"#)
        );
        assert_eq!(
            response("/v1/oauth/token", r#"{"code":"good-code"}"#)?,
            (
                200,
                "OK",
                r#"{"token_type": "bearer", "access_token": "fake-access", "refresh_token": "fake-refresh", "expires_in": 3600}"#
            )
        );
        assert_eq!(
            response("/other", "{}")?,
            (404, "Not Found", r#"{"error": "not_found"}"#)
        );
        Ok(())
    }
}
