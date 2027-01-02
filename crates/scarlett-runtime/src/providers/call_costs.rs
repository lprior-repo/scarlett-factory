use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rig_reqwest::reqwest::{self, StatusCode, header::HeaderMap};
use serde::Deserialize;

const RECEIPT_HEADER: &str = "x-ai-deals-requests";
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST_DETAIL_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CallReceipt(Vec<Sent>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    name: String,
    charge: Option<i64>,
}

impl Sent {
    fn parse(entry: &str) -> Option<Self> {
        let (name, charge) = match entry.split_once('=') {
            Some((name, charge)) => {
                let digits = charge.bytes().all(|byte| byte.is_ascii_digit());
                (name, Some(charge.parse().ok().filter(|_| digits)?))
            }
            None => (entry, None),
        };
        let id = name.strip_suffix('!').unwrap_or(name);
        let valid = name == "?"
            || (1..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        valid.then(|| Self {
            name: name.to_owned(),
            charge,
        })
    }

    fn unnamed() -> Self {
        Self {
            name: "?".to_owned(),
            charge: None,
        }
    }
}

impl CallReceipt {
    pub(crate) fn parse(text: &str) -> Self {
        if text == "none" {
            return Self(Vec::new());
        }
        let sent = text.split(',').map(|entry| Sent::parse(entry.trim()));
        Self(
            sent.collect::<Option<_>>()
                .unwrap_or_else(|| vec![Sent::unnamed()]),
        )
    }

    pub(crate) fn answer_charged(&mut self, microusd: i64) {
        if let Some(answer) = self.0.last_mut() {
            answer.charge.get_or_insert(microusd);
        }
    }

    pub(crate) fn has_unnamed(&self) -> bool {
        self.0
            .iter()
            .any(|sent| sent.name == "?" && sent.charge.is_none())
    }

    pub(crate) fn total(&self) -> Option<i64> {
        self.0
            .iter()
            .try_fold(0_i64, |total, sent| total.checked_add(sent.charge?))
    }

    pub(crate) async fn settle(&mut self, costs: Option<&RequestCosts>) -> Result<i64, String> {
        if self.has_unnamed() {
            return Err("a request was sent upstream but its id never came back".to_owned());
        }
        for sent in self.0.iter_mut().filter(|sent| sent.charge.is_none()) {
            let costs = costs.ok_or("the provider's request records cannot be read")?;
            sent.charge = Some(costs.charge(&sent.name).await?);
        }
        self.total()
            .ok_or_else(|| "the call's charges add up to an unsupported amount".to_owned())
    }
}

impl fmt::Display for CallReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        for (index, sent) in self.0.iter().enumerate() {
            let comma = if index > 0 { "," } else { "" };
            write!(f, "{comma}{}", sent.name)?;
            if let Some(charge) = sent.charge {
                write!(f, "={charge}")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(super) struct CapturedReceipt(Arc<Mutex<Option<CallReceipt>>>);

impl CapturedReceipt {
    pub(super) fn capture(&self, headers: &HeaderMap) {
        if let Some(value) = headers.get(RECEIPT_HEADER) {
            let receipt = CallReceipt::parse(value.to_str().unwrap_or("?"));
            *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(receipt);
        }
    }

    pub(super) fn get(&self) -> Option<CallReceipt> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[derive(Clone)]
pub struct RequestCosts {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

#[derive(Deserialize)]
struct RequestDetail {
    request_id: String,
    settlement_group: Option<String>,
    buyer_cost_micro: Option<i64>,
}

impl RequestCosts {
    pub(super) fn new(client: reqwest::Client, base_url: &str, api_key: &str) -> Self {
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: api_key.to_owned(),
        }
    }

    async fn charge(&self, name: &str) -> Result<i64, String> {
        let id = name.trim_end_matches('!');
        let unreadable = |error: &dyn fmt::Display| {
            format!("the provider's record of request {id} could not be read: {error}")
        };
        let reply = self
            .client
            .get(format!("{}/requests/{id}", self.base_url))
            .bearer_auth(&self.api_key)
            .timeout(LOOKUP_TIMEOUT)
            .send()
            .await
            .map_err(|error| unreadable(&error.without_url()))?;
        match reply.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND if name.ends_with('!') => return Ok(0),
            StatusCode::NOT_FOUND => {
                return Err(format!("the provider has no record of request {id}"));
            }
            StatusCode::CONFLICT => {
                return Err(format!("the provider has not settled request {id} yet"));
            }
            status => {
                return Err(format!(
                    "the provider's record of request {id} answered with HTTP status {status}"
                ));
            }
        }
        let body = crate::turn::rig_http::read_bounded(reply, MAX_REQUEST_DETAIL_BYTES, LOOKUP_TIMEOUT)
            .await.map_err(|error| unreadable(&error))?;
        let detail: RequestDetail = serde_json::from_slice(&body).map_err(|error| unreadable(&error))?;
        if detail.request_id != id {
            return Err(format!(
                "the provider answered for another request than {id}"
            ));
        }
        match (detail.settlement_group.as_deref(), detail.buyer_cost_micro) {
            (Some("settled"), Some(charge @ 0..)) | (Some("not_charged"), Some(charge @ 0)) => {
                Ok(charge)
            }
            (Some("not_charged"), None) => Ok(0),
            (Some("pending"), _) => Err(format!("the provider has not settled request {id} yet")),
            _ => Err(format!(
                "the provider's record of request {id} states no final charge"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_oversized_provider_record_cannot_settle_a_charge() -> Result<(), Box<dyn std::error::Error>> {
        use axum::{Json, Router, extract::Path, routing::get};
        use serde_json::json;

        let app = Router::new().route("/requests/{id}", get(|Path(id): Path<String>| async move {
            let extra = if id == "large" { "x".repeat(MAX_REQUEST_DETAIL_BYTES) } else { String::new() };
            Json(json!({"request_id": id, "settlement_group": "settled", "buyer_cost_micro": 42, "extra": extra}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let client = reqwest::Client::builder().no_proxy().build()?;
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let costs = RequestCosts::new(client, &origin, "fixture-key");
        let small = costs.charge("small").await;
        let large = costs.charge("large").await;
        task.abort();
        assert_eq!(small, Ok(42));
        assert!(matches!(large, Err(message) if message.contains("exceeds 65536 bytes")));
        Ok(())
    }

    #[tokio::test]
    async fn a_receipt_totals_only_when_every_request_has_a_charge() {
        let mut receipt = CallReceipt::parse("a-1!=0,local=0,b_2=7,c");
        assert_eq!(receipt.to_string(), "a-1!=0,local=0,b_2=7,c");
        assert!(receipt.settle(None).await.is_err());
        receipt.answer_charged(5);
        assert_eq!(receipt.settle(None).await, Ok(12));

        let mut nothing = CallReceipt::parse("none");
        nothing.answer_charged(5);
        assert_eq!(nothing.settle(None).await, Ok(0));
    }

    #[tokio::test]
    async fn malformed_or_overflowing_receipts_never_total() {
        for text in [
            "", "a,,b", "a=-1", "a=+1", "a=", "../x", "a b", "?=1,?", "a=1=2",
        ] {
            let settled = CallReceipt::parse(text).settle(None).await;
            assert!(settled.is_err(), "{text:?}: {settled:?}");
        }
        let huge = format!("a={0},b={0}", i64::MAX);
        assert!(CallReceipt::parse(&huge).settle(None).await.is_err());
    }
}
