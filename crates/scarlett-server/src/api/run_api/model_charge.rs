#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use rig_core::completion::Usage;
use scarlett_runtime::turn::funded_http::{CallFunding, Settlement};
use scarlett_runtime::turn::provider::WireRequest;
use serde_json::{Map, Value};

use super::super::ProjectReads;
use super::models::{CompletionRequest, LlmFailure};

pub struct Charge {
    settlement: Option<Settlement>,
    usage: Option<Value>,
}

impl Charge {
    pub async fn admit(
        storage: &ProjectReads,
        request: &CompletionRequest,
    ) -> Result<Self, LlmFailure> {
        let funding = super::super::agent_generate::call_funding::for_provider(
            &storage.pool,
            Some(&request.caller.scope),
            &request.provider,
            &request.model,
            "run-api-completion",
            &uuid::Uuid::new_v4().to_string(),
        ).map_err(|error| LlmFailure { kind: "cost_refused".to_owned(), message: error.to_string() })?;
        let settlement = match funding {
            Some(funding) => Some(reserve(funding, request).await?),
            None => None,
        };
        Ok(Self {
            settlement,
            usage: None,
        })
    }

    pub fn record(&mut self, usage: &Usage) {
        self.usage = Some(usage_body(usage));
    }

    pub fn reject(&self, status: Option<u16>) {
        if let (Some(settlement), Some(status)) = (&self.settlement, status) {
            settlement.settle_buffered(status, None);
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if let Some(settlement) = &self.settlement {
            settlement.settle_buffered(200, self.usage.as_ref());
        }
    }
}

async fn reserve(
    funding: CallFunding,
    request: &CompletionRequest,
) -> Result<Settlement, LlmFailure> {
    let wire = WireRequest {
        path: String::new(),
        headers: BTreeMap::new(),
        body: request.document.clone(),
    };
    let call_id = funding.admit(&wire).await.map_err(|error| LlmFailure {
        kind: "cost_refused".to_owned(),
        message: error.to_string(),
    })?;
    Ok(Settlement::new(funding, call_id))
}

fn usage_body(usage: &Usage) -> Value {
    let counts = [
        ("input_tokens", usage.input_tokens),
        ("output_tokens", usage.output_tokens),
        ("cache_read_input_tokens", usage.cached_input_tokens),
        (
            "cache_creation_input_tokens",
            usage.cache_creation_input_tokens,
        ),
    ]
    .into_iter()
    .filter_map(|(name, count)| count.map(|count| (name.to_owned(), Value::from(count))))
    .collect::<Map<_, _>>();
    Value::Object(Map::from_iter([("usage".to_owned(), Value::Object(counts))]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_runtime::turn::funded_http::ReplyUsage;
    use serde_json::json;

    #[test]
    fn reported_counts_price_the_call_and_missing_counts_stay_unknown() {
        let mut usage = Usage::default();
        assert!(ReplyUsage::from_reply(&usage_body(&usage)).is_none());
        usage.input_tokens = Some(100);
        usage.output_tokens = Some(7);
        usage.cached_input_tokens = Some(40);
        let body = usage_body(&usage);
        assert_eq!(
            body,
            json!({"usage": {
                "input_tokens": 100,
                "output_tokens": 7,
                "cache_read_input_tokens": 40
            }})
        );
        assert!(ReplyUsage::from_reply(&body).is_some());
    }
}
