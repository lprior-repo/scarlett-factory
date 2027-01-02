use std::error::Error;

use serde_json::json;

const MAX_ENTRIES: usize = 8;
const MAX_ENTRY_BYTES: usize = 2048;

pub(crate) fn failure(error: &(dyn Error + 'static)) -> String {
    let mut entries = Vec::new();
    let mut current = Some(error);
    while let Some(cause) = current {
        entries.push(cause.to_string());
        current = cause.source();
    }
    bounded(entries)
}

pub(crate) fn reason(reason: &str) -> String {
    bounded(vec![reason.to_owned()])
}

fn bounded(mut entries: Vec<String>) -> String {
    if entries.len() > MAX_ENTRIES {
        let innermost = entries.pop();
        entries.truncate(MAX_ENTRIES - 1);
        entries.extend(innermost);
    }
    let chain: Vec<String> = entries.iter().map(|entry| scrubbed(entry)).collect();
    let outer = chain.first().cloned().unwrap_or_default();
    json!({"error": outer, "chain": chain}).to_string()
}

fn scrubbed(text: &str) -> String {
    let scrubbed = scarlett_scrub::line(text);
    let mut end = scrubbed.len().min(MAX_ENTRY_BYTES);
    while !scrubbed.is_char_boundary(end) {
        end -= 1;
    }
    scrubbed[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fmt;

    use serde_json::Value;

    use super::{failure, reason};

    #[derive(Debug)]
    struct Layer {
        message: String,
        cause: Option<Box<Layer>>,
    }

    impl fmt::Display for Layer {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(&self.message)
        }
    }

    impl Error for Layer {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            self.cause.as_deref().map(|cause| cause as &(dyn Error + 'static))
        }
    }

    fn chain_of(messages: &[String]) -> Layer {
        messages.iter().rev().fold(None, |cause: Option<Box<Layer>>, message| {
            Some(Box::new(Layer { message: message.clone(), cause }))
        })
        .map(|layer| *layer)
        .unwrap_or(Layer { message: String::new(), cause: None })
    }

    fn stored(body: &str) -> Value {
        serde_json::from_str(body).unwrap_or(Value::Null)
    }

    #[test]
    fn stores_the_chain_outermost_first_with_the_innermost_cause_last() {
        let error = chain_of(&["store write failed".into(), "pool closed".into(), "socket reset".into()]);
        let body = stored(&failure(&error));
        assert_eq!(body["error"], "store write failed");
        assert_eq!(body["chain"], serde_json::json!(["store write failed", "pool closed", "socket reset"]));
    }

    #[test]
    fn keeps_the_outermost_entries_and_the_innermost_cause_within_the_bound() {
        let messages: Vec<String> = (0..12).map(|index| format!("layer {index}")).collect();
        let body = stored(&failure(&chain_of(&messages)));
        let chain = body["chain"].as_array().cloned().unwrap_or_default();
        assert_eq!(chain.len(), 8);
        assert_eq!(chain.first(), Some(&Value::from("layer 0")));
        assert_eq!(chain.last(), Some(&Value::from("layer 11")));
    }

    #[test]
    fn bounds_each_entry_to_two_kibibytes() {
        let error = chain_of(&["x".repeat(5000)]);
        let body = stored(&failure(&error));
        let outer = body["error"].as_str().unwrap_or_default();
        assert!(outer.len() <= 2048);
    }

    #[test]
    fn a_plain_reason_is_stored_as_a_one_entry_chain() {
        let body = stored(&reason("invalid workflow turn"));
        assert_eq!(body["error"], "invalid workflow turn");
        assert_eq!(body["chain"], serde_json::json!(["invalid workflow turn"]));
    }
}
