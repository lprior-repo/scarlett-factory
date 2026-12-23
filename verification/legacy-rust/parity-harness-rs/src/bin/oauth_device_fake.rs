use std::fs::OpenOptions;
use std::io::{Read, Write};

use anyhow::{Context, Result, bail};
use form_urlencoded::parse;
use serde_json::{Map, Value, json};

const USER_CODE_PATH: &str = "/api/accounts/deviceauth/usercode";
const DEVICE_TOKEN_PATH: &str = "/api/accounts/deviceauth/token";
const TOKEN_PATH: &str = "/oauth/token";
const ACCOUNT_JWT: &str = "eyJhbGciOiJub25lIn0.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdC0xIn0sImVtYWlsIjoidXNlckBleGFtcGxlLmNvbSJ9.sig";
const NO_ACCOUNT_ACCESS_JWT: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJuby1hY2NvdW50In0.sig";
const NO_ACCOUNT_ID_JWT: &str = "eyJhbGciOiJub25lIn0.eyJlbWFpbCI6Im90aGVyQGV4YW1wbGUuY29tIn0.sig";

fn request_body(raw: &str) -> Result<Value> {
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Ok(serde_json::from_str(trimmed)?);
    }
    let mut values = Map::new();
    for (key, value) in parse(raw.as_bytes()) {
        if !value.is_empty() && !values.contains_key(key.as_ref()) {
            values.insert(key.into_owned(), Value::String(value.into_owned()));
        }
    }
    Ok(Value::Object(values))
}

fn record_request(log_path: &str, path: &str, body: &Value) -> Result<usize> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(log_path)?;
    file.lock()?;
    let mut previous = String::new();
    file.read_to_string(&mut previous)?;
    let mut issued = 0;
    for line in previous.lines() {
        if serde_json::from_str::<Value>(line)?["path"] == USER_CODE_PATH {
            issued += 1;
        }
    }
    writeln!(file, "{}", json!({"body":body, "path":path}))?;
    Ok(issued)
}

fn jwt_response(code: &str) -> Value {
    let (access, id) = if code == "noaccount-code" {
        (NO_ACCOUNT_ACCESS_JWT, NO_ACCOUNT_ID_JWT)
    } else {
        (ACCOUNT_JWT, ACCOUNT_JWT)
    };
    json!({
        "access_token": access,
        "refresh_token": "fake-refresh",
        "id_token": id,
        "expires_in": 3600
    })
}

fn response(
    path: &str,
    body: &Value,
    issued: usize,
    behaviours: &[&str],
) -> Result<(u16, &'static str, String)> {
    if path == USER_CODE_PATH {
        let Some(behaviour) = behaviours.get(issued) else {
            bail!("device behavior list exhausted")
        };
        return Ok((
            200,
            "OK",
            json!({
                "device_auth_id": format!("dev-{behaviour}-{}", issued + 1),
                "user_code": "ABCD-1234",
                "interval": 60
            })
            .to_string(),
        ));
    }
    if path == DEVICE_TOKEN_PATH {
        let device_id = body["device_auth_id"].as_str().unwrap_or_default();
        let behaviour = device_id.split('-').nth(1).unwrap_or_default();
        let result = match behaviour {
            "drop" => return Ok((0, "", String::new())),
            "pending" => (403, "Forbidden", json!({})),
            "notfound" => (404, "Not Found", json!({})),
            "fail" => (500, "Internal Server Error", json!({})),
            "success" => (
                200,
                "OK",
                json!({"authorization_code":"good-code","code_verifier":"verifier-fixed"}),
            ),
            "exchangebad" => (
                200,
                "OK",
                json!({"authorization_code":"bad-code","code_verifier":"verifier-fixed"}),
            ),
            "missingfields" => (200, "OK", json!({"authorization_code":"good-code"})),
            "noaccount" => (
                200,
                "OK",
                json!({"authorization_code":"noaccount-code","code_verifier":"verifier-fixed"}),
            ),
            _ => (404, "Not Found", json!({"error":"unknown_device"})),
        };
        return Ok((result.0, result.1, result.2.to_string()));
    }
    if path == TOKEN_PATH {
        let code = body["code"].as_str().unwrap_or_default();
        if !matches!(code, "good-code" | "noaccount-code") {
            return Ok((
                400,
                "Bad Request",
                json!({"error":"invalid_grant"}).to_string(),
            ));
        }
        return Ok((200, "OK", jwt_response(code).to_string()));
    }
    Ok((404, "Not Found", json!({"error":"not_found"}).to_string()))
}

fn main() -> Result<()> {
    let log_path = std::env::args()
        .nth(1)
        .context("expected upstream log path")?;
    let behaviours = std::env::var("SCARLETT_DEVICE_BEHAVIOURS")?;
    let behaviours: Vec<_> = behaviours.split(',').collect();
    parity_harness::serve_json(|method, path, body| {
        if method != "POST" {
            bail!("unsupported fixture request method");
        }
        let body = request_body(body)?;
        let issued = record_request(&log_path, path, &body)?;
        response(path, &body, issued, &behaviours)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        ACCOUNT_JWT, DEVICE_TOKEN_PATH, NO_ACCOUNT_ACCESS_JWT, NO_ACCOUNT_ID_JWT, TOKEN_PATH,
        USER_CODE_PATH, record_request, request_body, response,
    };
    use serde_json::{Value, json};

    #[test]
    fn serves_each_device_authorization_behavior() -> Result<(), Box<dyn std::error::Error>> {
        let behaviours = [
            "pending",
            "notfound",
            "fail",
            "success",
            "exchangebad",
            "missingfields",
            "noaccount",
            "drop",
            "pending",
            "pending",
        ];
        for (index, behavior) in behaviours.iter().enumerate() {
            let reply = response(USER_CODE_PATH, &json!({}), index, &behaviours)?;
            let start: Value = serde_json::from_str(&reply.2)?;
            assert_eq!(reply.0, 200);
            assert_eq!(
                start["device_auth_id"],
                format!("dev-{behavior}-{}", index + 1)
            );
            let poll = response(
                DEVICE_TOKEN_PATH,
                &json!({"device_auth_id":start["device_auth_id"]}),
                index,
                &behaviours,
            )?;
            match *behavior {
                "drop" => assert_eq!(poll, (0, "", String::new())),
                "pending" => assert_eq!((poll.0, poll.2), (403, "{}".to_owned())),
                "notfound" => assert_eq!((poll.0, poll.2), (404, "{}".to_owned())),
                "fail" => assert_eq!((poll.0, poll.2), (500, "{}".to_owned())),
                "success" | "exchangebad" | "noaccount" => assert_eq!(poll.0, 200),
                "missingfields" => assert_eq!(poll.2, r#"{"authorization_code":"good-code"}"#),
                _ => return Err("uncovered fixture behavior".into()),
            }
        }
        Ok(())
    }

    #[test]
    fn token_responses_preserve_fixture_claims() -> Result<(), Box<dyn std::error::Error>> {
        let good = response(TOKEN_PATH, &request_body("code=good-code")?, 0, &[])?;
        let good: Value = serde_json::from_str(&good.2)?;
        assert_eq!(good["access_token"], ACCOUNT_JWT);
        assert_eq!(good["id_token"], ACCOUNT_JWT);
        let no_account = response(TOKEN_PATH, &request_body("code=noaccount-code")?, 0, &[])?;
        let no_account: Value = serde_json::from_str(&no_account.2)?;
        assert_eq!(no_account["access_token"], NO_ACCOUNT_ACCESS_JWT);
        assert_eq!(no_account["id_token"], NO_ACCOUNT_ID_JWT);
        assert_eq!(
            response(TOKEN_PATH, &request_body("code=bad-code")?, 0, &[])?.0,
            400
        );
        Ok(())
    }

    #[test]
    fn request_log_shares_the_usercode_sequence_across_processes()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "oauth-device-fake-{}-{}.jsonl",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            record_request(
                path.to_str().ok_or("temporary path")?,
                USER_CODE_PATH,
                &json!({})
            )?,
            0
        );
        assert_eq!(
            record_request(
                path.to_str().ok_or("temporary path")?,
                "/oauth/token",
                &request_body("code=good-code")?
            )?,
            1
        );
        assert_eq!(
            record_request(
                path.to_str().ok_or("temporary path")?,
                USER_CODE_PATH,
                &json!({})
            )?,
            1
        );
        let records = std::fs::read_to_string(&path)?;
        let entries: Vec<Value> = records
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?;
        assert_eq!(entries[0]["path"], USER_CODE_PATH);
        assert_eq!(entries[1]["path"], TOKEN_PATH);
        assert_eq!(entries[1]["body"]["code"], "good-code");
        assert_eq!(entries[2]["path"], USER_CODE_PATH);
        std::fs::remove_file(path)?;
        Ok(())
    }
}
