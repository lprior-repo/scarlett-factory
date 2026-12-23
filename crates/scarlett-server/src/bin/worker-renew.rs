#[path = "worker_stage/transport.rs"]
mod transport;

use std::{env, path::PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

const ARGUMENT_COUNT: usize = 10;
const MAX_RESPONSE_BYTES: usize = 4_096;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Renewal {
    worker_id: String,
    work_id: String,
    repo_id: String,
    reservation_id: String,
    generation: i64,
    provider_run_id: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RenewalResponse {
    lease_expires_at_ms: i64,
}

impl Renewal {
    fn from_arguments(args: &[String]) -> Result<Self> {
        let generation = required_argument(args, 8, "GENERATION")?
            .parse::<i64>()
            .context("parsing GENERATION as an integer")?;
        ensure!(generation > 0, "GENERATION must be positive");
        let request = Self {
            worker_id: required_argument(args, 4, "WORKER_ID")?,
            work_id: required_argument(args, 5, "WORK_ID")?,
            repo_id: required_argument(args, 6, "REPO_ID")?,
            reservation_id: required_argument(args, 7, "RESERVATION_ID")?,
            generation,
            provider_run_id: required_argument(args, 9, "PROVIDER_RUN_ID")?,
        };
        ensure!(
            [
                &request.worker_id,
                &request.work_id,
                &request.repo_id,
                &request.reservation_id,
                &request.provider_run_id
            ]
            .iter()
            .all(|value| valid_fleet_identity(value)),
            "renewal identity contains an invalid identifier"
        );
        Ok(request)
    }
}

impl RenewalResponse {
    fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_RESPONSE_BYTES,
            "gateway renewal response has an invalid size"
        );
        let response: Self =
            serde_json::from_slice(bytes).context("parsing gateway renewal response")?;
        ensure!(
            response.lease_expires_at_ms > 0,
            "gateway returned a nonpositive lease expiry"
        );
        Ok(response)
    }
}

fn valid_fleet_identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

fn required_argument(args: &[String], index: usize, name: &str) -> Result<String> {
    let value = args
        .get(index)
        .with_context(|| format!("missing {name}"))?
        .clone();
    ensure!(!value.is_empty(), "{name} must not be empty");
    Ok(value)
}

async fn run() -> Result<()> {
    let mut arguments = env::args_os().skip(1);
    let args = (0..ARGUMENT_COUNT)
        .map(|_| {
            arguments
                .next()
                .context("missing positional argument")?
                .into_string()
                .map_err(|_| anyhow::anyhow!("positional arguments must be valid UTF-8"))
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        arguments.next().is_none(),
        "expected exactly {ARGUMENT_COUNT} positional arguments"
    );
    let origin = required_argument(&args, 0, "GATEWAY_HTTPS_ORIGIN")?;
    let ca = PathBuf::from(required_argument(&args, 1, "CA_PEM")?);
    let cert = PathBuf::from(required_argument(&args, 2, "CERT_PEM")?);
    let key = PathBuf::from(required_argument(&args, 3, "KEY_PEM")?);
    let renewal = Renewal::from_arguments(&args)?;
    let request_body = serde_json::to_vec(&renewal).context("encoding gateway renewal request")?;
    let client = transport::Client::new(&origin, &ca, &cert, &key)
        .context("creating authenticated gateway client")?;
    let bytes = client
        .request(
            hyper::Method::POST,
            "/v1/lease/renew",
            Some(request_body),
            MAX_RESPONSE_BYTES,
        )
        .await
        .context("requesting worker lease renewal")?;
    let response = RenewalResponse::parse(&bytes)?;
    println!(
        "{}",
        serde_json::to_string(&response).context("encoding renewal response")?
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    run().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> Vec<String> {
        [
            "https://gateway.example",
            "ca.pem",
            "cert.pem",
            "key.pem",
            "worker",
            "work",
            "repo",
            "reservation",
            "7",
            "provider-run",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn request_encodes_only_the_six_renewal_fields() {
        let request = Renewal::from_arguments(&args()).expect("valid renewal arguments");
        let value = serde_json::to_value(request).expect("serialize renewal");
        assert_eq!(value.as_object().expect("object").len(), 6);
        assert_eq!(value["worker_id"], "worker");
        assert_eq!(value["work_id"], "work");
        assert_eq!(value["repo_id"], "repo");
        assert_eq!(value["reservation_id"], "reservation");
        assert_eq!(value["generation"], 7);
        assert_eq!(value["provider_run_id"], "provider-run");
    }

    #[test]
    fn invalid_renewal_arguments_are_refused() {
        for (index, value) in [
            (4, ""),
            (4, "bad/value"),
            (8, "0"),
            (8, "9223372036854775808"),
            (9, "run\nvalue"),
        ] {
            let mut changed = args();
            changed[index] = value.to_owned();
            assert!(Renewal::from_arguments(&changed).is_err());
        }
    }

    #[test]
    fn provider_run_id_uses_the_gateway_512_byte_boundary() {
        for length in [257, 512] {
            let mut changed = args();
            changed[9] = "a".repeat(length);
            assert!(
                Renewal::from_arguments(&changed).is_ok(),
                "rejected provider_run_id length {length}"
            );
        }
        let mut changed = args();
        changed[9] = "a".repeat(513);
        assert!(
            Renewal::from_arguments(&changed).is_err(),
            "accepted provider_run_id length 513"
        );
    }

    #[test]
    fn malformed_unknown_and_nonpositive_responses_are_refused() {
        for bytes in [
            br#"{"lease_expires_at_ms":"123"}"#.as_slice(),
            br#"{"lease_expires_at_ms":123,"extra":true}"#.as_slice(),
            br#"{"lease_expires_at_ms":0}"#.as_slice(),
            br#"{"lease_expires_at_ms":-1}"#.as_slice(),
            b"not-json".as_slice(),
        ] {
            assert!(RenewalResponse::parse(bytes).is_err());
        }
    }

    #[test]
    fn positive_historic_expiry_is_returned_exactly_without_extra_fields() {
        let response = RenewalResponse::parse(br#"{"lease_expires_at_ms":1}"#).expect(
            "positive database lease expiry remains authoritative despite local clock skew",
        );
        assert_eq!(
            serde_json::to_string(&response).expect("serialize response"),
            r#"{"lease_expires_at_ms":1}"#
        );
    }
}
