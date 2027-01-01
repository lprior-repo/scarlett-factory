use super::failure;
use crate::flow::store::types::StepKey;
use regex::Regex;
use scarlett_core::contracts::factory_dispatch_errors::sanitize_dispatch_error;
use scarlett_flow::{Event, engine::Outcome, ids::FiringId, limits::MAX_PAYLOAD_BYTES};
use serde_json::Value;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::LazyLock;

const SECRET: &str = "secret_result";
const LIMIT: &str = "output_limit";
const MAX_DEPTH: usize = 64;

type Check<T = ()> = Result<T, &'static str>;

struct Rules {
    field: Regex,
    credential: Regex,
    candidate: Regex,
    name: Regex,
}

fn rules() -> Check<&'static Rules> {
    static RULES: LazyLock<Result<Rules, regex::Error>> = LazyLock::new(|| {
        let field = concat!(
            r"(?:token|(?:api|access|auth|bearer|refresh|session|id|oauth|personal[-_ ]?access)[-_ ]?token",
            r"|bearer|authorization|api[-_ ]?key|access[-_ ]?key(?:[-_ ]?id)?|private[-_ ]?key",
            r"|secret(?:[-_ ]?key)?|client[-_ ]?secret|password|passwd|passphrase|credentials?|cookie|github[-_ ]?pat)",
        );
        let material = concat!(
            r"\bbasic\s+[a-z0-9+/]{8,}={0,2}|//[^\s/?#@]+@",
            r"|-----begin\s+(?:[a-z0-9-]+\s+)*private\s+key",
            r"|(?:^|[^a-z0-9])(?:sk-[a-z0-9_-]{3,}|gh[pousr]_[a-z0-9]{6,}|github_pat_[a-z0-9_]+",
            r"|glpat-[a-z0-9_-]+|xox[abprs]-[a-z0-9-]+|(?:AKIA|ASIA)[a-z0-9]{16}",
            r"|AIza[a-z0-9_-]{30,}|eyJ[a-z0-9_-]+\.[a-z0-9_-]+\.[a-z0-9_-]+)",
        );
        Ok(Rules {
            field: Regex::new(&format!(
                r"(?i)(?:(?:^|[^a-z0-9]){field}|[a-z0-9](?-i:Token|Password|Secret|ApiKey|PrivateKey))$"
            ))?,
            credential: Regex::new(&format!(
                r#"(?i)(?:^|[^a-z0-9]){field}[\s"']*[:=]\s*\S|(?:^|[^a-z0-9])(?:bearer|authorization|token|api[-_ ]?key|--{field})\s+\S|{material}"#
            ))?,
            candidate: Regex::new(r"[A-Za-z0-9_+=/-]{24,}")?,
            name: Regex::new(r"^[A-Za-z_][A-Za-z0-9_.:/-]*$")?,
        })
    });
    RULES.as_ref().map_err(|_| LIMIT)
}

impl Rules {
    fn text(&self, text: &str) -> Check {
        if text.len() > MAX_PAYLOAD_BYTES {
            return Err(LIMIT);
        }
        if self.credential.is_match(text) {
            return Err(SECRET);
        }
        for run in self.candidate.find_iter(text) {
            let token = run.as_str();
            if !token.bytes().any(|c| c.is_ascii_uppercase())
                || !token.bytes().any(|c| c.is_ascii_lowercase())
                || !token.bytes().any(|c| c.is_ascii_digit())
            {
                continue;
            }
            let segments = token
                .split('/')
                .filter(|part| part.len() >= 24 && part.len() < token.len());
            for candidate in std::iter::once(token).chain(segments) {
                if sanitize_dispatch_error(candidate)
                    .map_err(|_| LIMIT)?
                    .contains("[redacted]")
                {
                    return Err(SECRET);
                }
            }
        }
        Ok(())
    }

    fn entry(&self, key: &str, value: &Value, depth: usize) -> Check {
        self.text(key)?;
        if key.starts_with("$serde_json::private::") {
            return Err(LIMIT);
        }
        if self.field.is_match(key.trim()) && value.get("$secret").is_none() {
            return Err(SECRET);
        }
        self.value(value, depth)
    }

    fn value(&self, value: &Value, depth: usize) -> Check {
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        match value {
            Value::String(text) => self.text(text),
            Value::Array(items) => items
                .iter()
                .try_for_each(|item| self.value(item, depth + 1)),
            Value::Object(map) => {
                if let Some(reference) = map.get("$secret") {
                    let name = reference.as_str().ok_or(SECRET)?;
                    if map.len() != 1 || !self.name.is_match(name) {
                        return Err(SECRET);
                    }
                    return self.value(reference, depth + 1);
                }
                map.iter()
                    .try_for_each(|(key, item)| self.entry(key, item, depth + 1))
            }
            Value::Number(number) if number.as_f64().is_none() => Err(LIMIT),
            _ => Ok(()),
        }
    }

    fn outcome(&self, mut outcome: &Outcome) -> Check {
        for depth in 0..=MAX_DEPTH {
            self.value(&outcome.output, depth)?;
            for text in outcome.class.iter().chain(&outcome.message) {
                self.text(text)?;
            }
            for (key, value) in outcome.kv.iter().chain(&outcome.metrics) {
                self.entry(key, value, depth)?;
            }
            for piece in outcome.splice.iter().flat_map(|splice| &splice.pieces) {
                for scope in &piece.scopes {
                    self.text(&scope.name)?;
                }
                for node in &piece.nodes {
                    self.text(&node.name)?;
                    self.text(&node.kind)?;
                    self.value(&node.config, depth)?;
                    for text in node
                        .condition
                        .iter()
                        .chain(&node.cancel_group)
                        .chain(&node.retry.classes)
                    {
                        self.text(text)?;
                    }
                    if let Some(fan) = &node.fanout {
                        self.text(&fan.items)?;
                    }
                }
                for edge in &piece.edges {
                    for text in edge.when.iter().chain(&edge.map).chain(&edge.rank) {
                        self.text(text)?;
                    }
                }
            }
            let Some(original) = outcome.original.as_deref() else {
                return Ok(());
            };
            outcome = original;
        }
        Err(LIMIT)
    }
}

#[must_use]
pub fn safe(value: &Value) -> bool {
    rules().and_then(|rules| rules.value(value, 0)).is_ok()
}

fn discard(mut outcome: Outcome) {
    let mut pending = Vec::new();
    loop {
        pending.extend(Rc::into_inner(outcome.output));
        pending.extend(outcome.kv.into_values());
        pending.extend(outcome.metrics.into_iter().map(|(_, value)| value));
        for piece in outcome.splice.into_iter().flat_map(|splice| splice.pieces) {
            for node in piece.nodes {
                pending.extend(Rc::into_inner(node.config));
            }
        }
        while let Some(value) = pending.pop() {
            match value {
                Value::Array(items) => pending.extend(items),
                Value::Object(map) => pending.extend(map.into_iter().map(|(_, value)| value)),
                _ => {}
            }
        }
        let Some(original) = outcome.original else {
            break;
        };
        outcome = *original;
    }
}

struct Limited<W> {
    writer: W,
    remaining: usize,
}

impl<W: Write> Write for Limited<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other(LIMIT))?;
        self.writer.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

fn encode(firing: FiringId, attempt: u32, outcome: Outcome, writer: impl Write) -> Check<Outcome> {
    if let Err(class) = rules().and_then(|rules| rules.outcome(&outcome)) {
        discard(outcome);
        return Err(class);
    }
    let event = Event::Finished {
        firing,
        attempt,
        outcome,
    };
    let output = Limited {
        writer,
        remaining: MAX_PAYLOAD_BYTES,
    };
    serde_json::to_writer(output, &event).map_err(|_| LIMIT)?;
    let Event::Finished { outcome, .. } = event else {
        return Err(LIMIT);
    };
    Ok(outcome)
}

#[must_use]
pub fn accept(outcome: Outcome) -> Outcome {
    match encode(FiringId::new(0), 0, outcome, io::sink()) {
        Ok(outcome) => outcome,
        Err(class) => failure(class),
    }
}

pub fn finish(key: StepKey, outcome: Outcome) -> Result<String, sqlx::Error> {
    let (Ok(firing), Ok(attempt)) = (u32::try_from(key.firing), u32::try_from(key.attempt)) else {
        discard(outcome);
        return Err(sqlx::Error::Protocol(
            "invalid finished step key".to_owned(),
        ));
    };
    let firing = FiringId::new(firing);
    let mut body = Vec::new();
    if let Err(class) = encode(firing, attempt, outcome, &mut body) {
        body.clear();
        let event = Event::Finished {
            firing,
            attempt,
            outcome: failure(class),
        };
        serde_json::to_writer(&mut body, &event)
            .map_err(|_| sqlx::Error::Protocol("failed to encode step failure".to_owned()))?;
    }
    String::from_utf8(body).map_err(|_| sqlx::Error::Protocol("invalid finished event".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_flow::engine::Status;
    use scarlett_flow::graph::{Graph, Node, Permission};
    use scarlett_flow::splice::Splice;
    use serde_json::json;
    use uuid::Uuid;

    fn key() -> StepKey {
        StepKey {
            run_id: Uuid::nil(),
            execution: 1,
            firing: 12345,
            attempt: 12,
        }
    }

    fn success(value: Value) -> Outcome {
        Outcome::new(Status::Success, value)
    }

    #[test]
    fn references_are_opaque_only_as_single_field_objects() {
        let value = json!({"auth": [{"api_key": {"$secret": "PROVIDER_KEY"}}]});
        assert!(safe(&value));
        assert_eq!(accept(success(value)).status, Status::Success);
        for bad in [
            json!({"$secret": "NAME", "other": true}),
            json!({"$secret": "Bearer synthetic"}),
            json!({"$secret": "sk-synthetic"}),
            json!({"apiKey": {"$secret": 42}}),
            json!({"env": {"SERVICE_TOKEN": "synthetic"}}),
            json!({"providerToken": "synthetic"}),
            json!({"url": "https://user:synthetic@example.invalid/path"}),
            json!({"log": "-----BEGIN OPENSSH PRIVATE KEY-----"}),
        ] {
            assert!(!safe(&bad));
        }
    }

    #[test]
    fn secrets_in_nested_metadata_replace_the_whole_result() -> Result<(), sqlx::Error> {
        for field in ["class", "message", "metrics", "kv", "splice"] {
            let mut original = success(Value::Null);
            let secret = "Bearer synthetic".to_owned();
            match field {
                "class" => original.class = Some(secret),
                "message" => original.message = Some(secret),
                "metrics" => {
                    original
                        .metrics
                        .insert("usage".into(), json!([{"token": "synthetic"}]));
                }
                "kv" => {
                    original.kv.insert(secret, Value::Null);
                }
                _ => {
                    let node = Node {
                        config: Rc::new(json!({"password": "synthetic"})),
                        ..Node::default()
                    };
                    original.splice = Some(Splice {
                        mode: Permission::Append,
                        pieces: vec![Graph {
                            nodes: vec![node],
                            params: Default::default(),
                            env: Default::default(),
                            ..Graph::default()
                        }],
                    });
                }
            }
            let mut outcome = success(json!("discarded"));
            outcome.original = Some(Box::new(original));
            let body = finish(key(), outcome)?;
            assert!(!body.contains("synthetic"));
            assert!(!body.contains("discarded"));
            assert!(body.contains(SECRET));
        }
        Ok(())
    }

    #[test]
    fn long_plain_output_and_late_credentials_are_distinguished() {
        let mut text = "plain summary ".repeat(500);
        assert!(safe(&json!({"tokens": 200, "summary": &text})));
        text.push_str("ghp_0123456789abcdef");
        assert_eq!(
            accept(success(Value::String(text))).class.as_deref(),
            Some(SECRET)
        );
        let path = format!("{}/Ab1xy-Cd2xy-Ef3xy-Gh4xy-Ij5xy", "plain/".repeat(100));
        assert!(!safe(&Value::String(path)));
    }

    #[test]
    fn enforces_serialized_event_boundary_and_depth() -> Result<(), sqlx::Error> {
        let overhead = finish(key(), success(json!("")))?.len();
        let available = MAX_PAYLOAD_BYTES - overhead;
        let exact = finish(key(), success(Value::String("a".repeat(available))))?;
        assert_eq!(exact.len(), MAX_PAYLOAD_BYTES);
        let overflow = finish(key(), success(Value::String("a".repeat(available + 1))))?;
        assert!(overflow.contains(LIMIT));
        let escaped = success(Value::String("\n".repeat(MAX_PAYLOAD_BYTES / 2)));
        assert_eq!(accept(escaped).class.as_deref(), Some(LIMIT));
        let nested = (0..1000).fold(Value::Null, |value, _| Value::Array(vec![value]));
        assert_eq!(accept(success(nested)).class.as_deref(), Some(LIMIT));
        Ok(())
    }
}
