use serde_json::{Map, Value};

use super::thresholds::js_round;

#[derive(Clone, Debug, PartialEq)]
pub struct BufferedChunk {
    pub id: String,
    pub cycle_id: Option<String>,
    pub observations: String,
    pub token_count: f64,
    pub message_ids: Vec<String>,
    pub message_tokens: Option<f64>,
    pub last_observed_at_ms: Option<i64>,
    pub suggested_continuation: Option<String>,
    pub current_task: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MalformedChunk {
    pub index: usize,
    pub field: &'static str,
}

pub fn parse_buffered_chunks<F>(
    raw: &Value,
    parse_ms: F,
) -> Result<Vec<BufferedChunk>, MalformedChunk>
where
    F: Fn(&str) -> Option<i64>,
{
    let Some(items) = raw.as_array() else {
        return Ok(Vec::new());
    };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| parse_chunk(item, index, &parse_ms))
        .collect()
}

fn parse_chunk<F>(item: &Value, index: usize, parse_ms: &F) -> Result<BufferedChunk, MalformedChunk>
where
    F: Fn(&str) -> Option<i64>,
{
    let malformed = |field: &'static str| MalformedChunk { index, field };
    let obj: &Map<String, Value> = item.as_object().ok_or_else(|| malformed("object"))?;
    let text = |key: &'static str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| malformed(key))
    };
    let optional_text = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_owned);

    let id = text("id")?;
    let observations = text("observations")?;
    let token_count = obj
        .get("tokenCount")
        .and_then(Value::as_f64)
        .ok_or_else(|| malformed("tokenCount"))?;
    let message_ids = obj
        .get("messageIds")
        .and_then(Value::as_array)
        .ok_or_else(|| malformed("messageIds"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| malformed("messageIds"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let last_observed_at_ms = match optional_text("lastObservedAt").filter(|s| !s.is_empty()) {
        None => None,
        Some(s) => Some(parse_ms(&s).ok_or_else(|| malformed("lastObservedAt"))?),
    };

    Ok(BufferedChunk {
        id,
        cycle_id: optional_text("cycleId"),
        observations,
        token_count,
        message_ids,
        message_tokens: obj.get("messageTokens").and_then(Value::as_f64),
        last_observed_at_ms,
        suggested_continuation: optional_text("suggestedContinuation"),
        current_task: optional_text("currentTask"),
    })
}

pub fn apply_refreshed_message_tokens(
    chunks: &mut [BufferedChunk],
    refreshed: &[(&str, Option<f64>)],
) {
    for chunk in chunks.iter_mut() {
        if let Some((_, tokens)) = refreshed.iter().rev().find(|(id, _)| *id == chunk.id) {
            chunk.message_tokens = *tokens;
        }
    }
}

pub fn is_buffered_chunk_covered_by_cursor(
    chunk_last_observed_ms: i64,
    cursor_ms: Option<i64>,
) -> bool {
    cursor_ms.is_some_and(|cursor| cursor >= chunk_last_observed_ms - 1)
}

pub fn should_append_buffered_chunk(
    existing: &[BufferedChunk],
    cycle_id: Option<&str>,
    last_observed_at_ms: i64,
    cursor_ms: Option<i64>,
) -> bool {
    let duplicate = existing.iter().any(|c| c.cycle_id.as_deref() == cycle_id);
    !duplicate && !is_buffered_chunk_covered_by_cursor(last_observed_at_ms, cursor_ms)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriggerInput {
    pub current_tokens: f64,
    pub buffer_tokens: Option<f64>,
    pub message_tokens_threshold: Option<f64>,
    pub db_boundary_tokens: f64,
    pub mem_boundary_tokens: f64,
    pub in_flight: bool,
}

pub fn should_trigger_async_observation(input: TriggerInput) -> bool {
    let buffer = match input.buffer_tokens {
        Some(b) if b > 0.0 => b,
        _ => return false,
    };
    if input.in_flight {
        return false;
    }
    let ramp_point = match input.message_tokens_threshold {
        Some(t) if t != 0.0 && !t.is_nan() => t - buffer * 1.1,
        _ => f64::INFINITY,
    };
    let effective = if input.current_tokens >= ramp_point {
        buffer / 2.0
    } else {
        buffer
    };
    let last_boundary = input.db_boundary_tokens.max(input.mem_boundary_tokens);
    (input.current_tokens / effective).floor() > (last_boundary / effective).floor()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActivationPolicy {
    pub message_tokens_threshold: f64,
    pub activation_ratio: f64,
    pub force_max_activation: bool,
}

pub fn select_chunk_count(
    message_tokens: &[f64],
    pending_message_tokens: f64,
    policy: ActivationPolicy,
) -> usize {
    if message_tokens.is_empty() {
        return 0;
    }
    let retention_floor = policy.message_tokens_threshold * (1.0 - policy.activation_ratio);
    let target = (pending_message_tokens - retention_floor).max(0.0);

    let mut cumulative = 0.0;
    let mut best_over_boundary = 0_usize;
    let mut best_over_tokens = 0.0;
    let mut best_under_boundary = 0_usize;
    let mut best_under_tokens = 0.0;
    for (i, tokens) in message_tokens.iter().enumerate() {
        cumulative += tokens;
        let boundary = i + 1;
        if cumulative >= target {
            if best_over_boundary == 0 || cumulative < best_over_tokens {
                best_over_boundary = boundary;
                best_over_tokens = cumulative;
            }
        } else if cumulative > best_under_tokens {
            best_under_boundary = boundary;
            best_under_tokens = cumulative;
        }
    }

    let max_overshoot = retention_floor * 0.95;
    let overshoot = best_over_tokens - target;
    let remaining_after_over = pending_message_tokens - best_over_tokens;
    let remaining_after_under = pending_message_tokens - best_under_tokens;
    let min_remaining = 1000.0_f64.min(retention_floor);

    let over_is_acceptable = policy.force_max_activation || overshoot <= max_overshoot;
    let chosen =
        if best_over_boundary > 0 && over_is_acceptable && remaining_after_over >= min_remaining {
            best_over_boundary
        } else if best_under_boundary > 0 && remaining_after_under >= min_remaining {
            best_under_boundary
        } else if best_over_boundary > 0 {
            best_over_boundary
        } else {
            1
        };
    chosen.min(message_tokens.len())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Activation {
    pub chunks_activated: usize,
    pub observations: String,
    pub observation_tokens: f64,
    pub message_tokens: f64,
    pub pending_message_tokens_after: f64,
    pub message_count: usize,
    pub cycle_ids: Vec<String>,
    pub message_ids: Vec<String>,
    pub boundary_ms: i64,
    pub new_cursor_ms: i64,
    pub suggested_continuation: Option<String>,
    pub current_task: Option<String>,
}

pub fn activate(
    chunks: &[BufferedChunk],
    pending_message_tokens: f64,
    policy: ActivationPolicy,
    input_last_observed_ms: Option<i64>,
    record_cursor_ms: Option<i64>,
    now_ms: i64,
) -> Option<Activation> {
    if chunks.is_empty() {
        return None;
    }
    let weights: Vec<f64> = chunks
        .iter()
        .map(|c| c.message_tokens.unwrap_or(0.0))
        .collect();
    let n = select_chunk_count(&weights, pending_message_tokens, policy);
    let activated = || chunks.iter().take(n);

    let observation_sum: f64 = activated().map(|c| c.token_count).sum();
    let message_sum: f64 = activated().map(|c| c.message_tokens.unwrap_or(0.0)).sum();
    let observation_tokens = js_round(observation_sum);
    let message_tokens = js_round(message_sum);
    let latest = chunks.get(n.saturating_sub(1))?;
    let boundary_ms = input_last_observed_ms
        .or(latest.last_observed_at_ms)
        .unwrap_or(now_ms);

    Some(Activation {
        chunks_activated: n,
        observations: activated()
            .map(|c| c.observations.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
        observation_tokens,
        message_tokens,
        pending_message_tokens_after: (pending_message_tokens - message_tokens).max(0.0),
        message_count: activated().map(|c| c.message_ids.len()).sum(),
        cycle_ids: activated()
            .filter_map(|c| c.cycle_id.clone())
            .filter(|id| !id.is_empty())
            .collect(),
        message_ids: activated()
            .flat_map(|c| c.message_ids.iter().cloned())
            .collect(),
        boundary_ms,
        new_cursor_ms: record_cursor_ms.map_or(boundary_ms, |cursor| cursor.max(boundary_ms)),
        suggested_continuation: latest.suggested_continuation.clone(),
        current_task: latest.current_task.clone(),
    })
}

pub fn message_boundary(iso_at: &str) -> String {
    format!("\n\n--- message boundary ({iso_at}) ---\n\n")
}

pub fn max_message_timestamp_ms(created_ms: &[Option<i64>], now_ms: i64) -> i64 {
    created_ms
        .iter()
        .flatten()
        .copied()
        .filter(|ms| *ms > 0)
        .max()
        .unwrap_or(now_ms)
}

pub fn async_buffer_last_observed_at_ms(
    observations: &str,
    created_ms: &[Option<i64>],
    now_ms: i64,
) -> i64 {
    if observations.is_empty() {
        return now_ms;
    }
    max_message_timestamp_ms(created_ms, now_ms) + 1
}

pub fn resource_section_boundary_ms(last_observed_ms: Option<i64>, now_ms: i64) -> i64 {
    last_observed_ms.unwrap_or(now_ms)
}

pub fn merge_active_observations(
    existing: Option<&str>,
    boundary: &str,
    activation: &Activation,
) -> String {
    match existing {
        Some(text) if !text.is_empty() => format!("{text}{boundary}{}", activation.observations),
        _ => activation.observations.clone(),
    }
}

pub struct NewChunk<'a> {
    pub id: &'a str,
    pub cycle_id: Option<&'a str>,
    pub observations: &'a str,
    pub token_count: f64,
    pub message_ids: &'a [String],
    pub message_tokens: Option<f64>,
    pub last_observed_at_iso: &'a str,
    pub created_at_iso: &'a str,
    pub suggested_continuation: Option<&'a str>,
    pub current_task: Option<&'a str>,
    pub thread_title: Option<&'a str>,
}

fn js_json_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

pub fn stored_chunk_json(chunk: &NewChunk<'_>) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::from(chunk.id));
    if let Some(cycle) = chunk.cycle_id {
        obj.insert("cycleId".to_owned(), Value::from(cycle));
    }
    obj.insert("observations".to_owned(), Value::from(chunk.observations));
    obj.insert(
        "tokenCount".to_owned(),
        js_json_number(js_round(chunk.token_count)),
    );
    obj.insert("messageIds".to_owned(), Value::from(chunk.message_ids));
    obj.insert(
        "messageTokens".to_owned(),
        js_json_number(js_round(chunk.message_tokens.unwrap_or(0.0))),
    );
    obj.insert(
        "lastObservedAt".to_owned(),
        Value::from(chunk.last_observed_at_iso),
    );
    obj.insert("createdAt".to_owned(), Value::from(chunk.created_at_iso));
    for (key, value) in [
        ("suggestedContinuation", chunk.suggested_continuation),
        ("currentTask", chunk.current_task),
        ("threadTitle", chunk.thread_title),
    ] {
        if let Some(v) = value {
            obj.insert(key.to_owned(), Value::from(v));
        }
    }
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_int(s: &str) -> Option<i64> {
        s.parse::<i64>().ok()
    }

    fn trigger(current: f64, last_db: f64) -> TriggerInput {
        TriggerInput {
            current_tokens: current,
            buffer_tokens: Some(1000.0),
            message_tokens_threshold: Some(40000.0),
            db_boundary_tokens: last_db,
            mem_boundary_tokens: 0.0,
            in_flight: false,
        }
    }

    fn chunk(
        id: &str,
        cycle: Option<&str>,
        tokens: f64,
        message_tokens: Option<f64>,
        ms: i64,
    ) -> BufferedChunk {
        BufferedChunk {
            id: id.to_owned(),
            cycle_id: cycle.map(str::to_owned),
            observations: format!("obs-{id}"),
            token_count: tokens,
            message_ids: vec![format!("{id}-m")],
            message_tokens,
            last_observed_at_ms: Some(ms),
            suggested_continuation: None,
            current_task: None,
        }
    }

    fn policy() -> ActivationPolicy {
        ActivationPolicy {
            message_tokens_threshold: 1000.0,
            activation_ratio: 0.5,
            force_max_activation: false,
        }
    }

    #[test]
    fn trigger_fires_only_on_a_new_interval() {
        assert!(should_trigger_async_observation(trigger(2500.0, 0.0)));
        assert!(!should_trigger_async_observation(trigger(1900.0, 2000.0)));
    }

    #[test]
    fn trigger_halves_the_interval_past_the_ramp_point() {
        assert!(should_trigger_async_observation(trigger(38950.0, 38450.0)));
    }

    #[test]
    fn trigger_is_off_when_disabled_or_in_flight() {
        let disabled = TriggerInput {
            buffer_tokens: None,
            ..trigger(5000.0, 0.0)
        };
        assert!(!should_trigger_async_observation(disabled));
        let busy = TriggerInput {
            in_flight: true,
            ..trigger(5000.0, 0.0)
        };
        assert!(!should_trigger_async_observation(busy));
    }

    #[test]
    fn selection_prefers_under_when_the_over_boundary_leaves_too_little() {
        assert_eq!(
            select_chunk_count(&[300.0, 300.0, 300.0, 300.0], 1200.0, policy()),
            2
        );
        assert_eq!(
            select_chunk_count(&[500.0, 500.0, 500.0, 200.0], 1700.0, policy()),
            2
        );
    }

    #[test]
    fn selection_of_no_chunks_is_zero() {
        assert_eq!(select_chunk_count(&[], 1200.0, policy()), 0);
    }

    #[test]
    fn refreshed_weights_apply_by_id_with_later_entries_winning() {
        let mut chunks = vec![
            chunk("a", None, 1.0, Some(1.0), 1000),
            chunk("b", None, 1.0, Some(2.0), 1000),
        ];
        apply_refreshed_message_tokens(&mut chunks, &[("a", Some(7.0)), ("a", None)]);
        let weights: Vec<Option<f64>> = chunks.iter().map(|c| c.message_tokens).collect();
        assert_eq!(weights, vec![None, Some(2.0)]);
    }

    #[test]
    fn parse_reads_the_persisted_shape_and_rejects_missing_fields() -> Result<(), &'static str> {
        let raw = json!([{
            "id": "ombuf-1", "cycleId": "c1", "observations": "o1", "tokenCount": 10,
            "messageIds": ["m1", "m2"], "messageTokens": 300, "lastObservedAt": "1000",
            "createdAt": "2026-12-07T00:00:00.000Z", "currentTask": "t"
        }]);
        let chunks = parse_buffered_chunks(&raw, parse_int).map_err(|_| "well-formed chunk")?;
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks.first().map(|c| c.last_observed_at_ms),
            Some(Some(1000))
        );
        assert_eq!(
            chunks.first().and_then(|c| c.current_task.clone()),
            Some("t".to_owned())
        );

        let missing = json!([{ "observations": "o", "tokenCount": 1, "messageIds": [], "lastObservedAt": "1" }]);
        assert_eq!(
            parse_buffered_chunks(&missing, parse_int),
            Err(MalformedChunk {
                index: 0,
                field: "id"
            })
        );
        assert_eq!(
            parse_buffered_chunks(&Value::Null, parse_int),
            Ok(Vec::new())
        );
        Ok(())
    }

    #[test]
    fn append_skips_duplicate_cycles_and_covered_chunks() {
        let existing = vec![chunk("a", Some("c1"), 10.0, Some(300.0), 1000)];
        assert!(!should_append_buffered_chunk(
            &existing,
            Some("c1"),
            5000,
            None
        ));
        assert!(!should_append_buffered_chunk(
            &existing,
            Some("c2"),
            1000,
            Some(1001)
        ));
        assert!(should_append_buffered_chunk(
            &existing,
            Some("c2"),
            1000,
            Some(998)
        ));
        assert!(should_append_buffered_chunk(
            &existing,
            Some("c2"),
            1000,
            None
        ));
    }

    #[test]
    fn activation_sums_rounds_and_takes_the_latest_chunk_hints() -> Result<(), &'static str> {
        let mut a = chunk("a", Some("c1"), 10.4, Some(300.6), 1000);
        a.message_ids = vec!["m1".to_owned(), "m2".to_owned()];
        let mut b = chunk("b", Some("c2"), 20.2, Some(300.2), 2000);
        b.suggested_continuation = Some("cont".to_owned());
        b.current_task = Some("task".to_owned());
        let chunks = vec![a, b];

        let out = activate(&chunks, 900.0, policy(), None, None, 0).ok_or("chunks present")?;
        assert_eq!(out.chunks_activated, 1);
        assert_eq!(out.observations, "obs-a");
        assert_eq!(out.observation_tokens, 10.0);
        assert_eq!(out.message_tokens, 301.0);
        assert_eq!(out.pending_message_tokens_after, 599.0);
        assert_eq!(out.message_count, 2);
        assert_eq!(out.cycle_ids, vec!["c1".to_owned()]);
        assert_eq!(out.message_ids, vec!["m1".to_owned(), "m2".to_owned()]);
        assert_eq!(out.boundary_ms, 1000);
        assert_eq!(out.new_cursor_ms, 1000);
        assert_eq!(out.suggested_continuation, None);

        let with_cursor = activate(&chunks, 900.0, policy(), Some(1500), Some(5000), 0)
            .ok_or("chunks present")?;
        assert_eq!(with_cursor.boundary_ms, 1500);
        assert_eq!(with_cursor.new_cursor_ms, 5000);

        assert!(activate(&[], 900.0, policy(), None, None, 0).is_none());
        Ok(())
    }

    #[test]
    fn boundary_falls_back_to_the_injected_clock_without_a_chunk_timestamp()
    -> Result<(), &'static str> {
        let mut no_timestamp = chunk("a", None, 1.0, Some(0.0), 1000);
        no_timestamp.last_observed_at_ms = None;
        let out =
            activate(&[no_timestamp], 0.0, policy(), None, None, 4242).ok_or("chunks present")?;
        assert_eq!(out.boundary_ms, 4242);
        assert_eq!(out.new_cursor_ms, 4242);
        Ok(())
    }

    #[test]
    fn active_observations_are_joined_with_the_boundary_only_when_present()
    -> Result<(), &'static str> {
        let activation = activate(
            &[chunk("a", None, 1.0, Some(0.0), 1000)],
            0.0,
            policy(),
            None,
            None,
            0,
        )
        .ok_or("chunks present")?;
        let boundary = message_boundary("1970-01-01T00:00:01.000Z");
        assert_eq!(
            merge_active_observations(Some("prior"), &boundary, &activation),
            format!("prior{boundary}obs-a")
        );
        assert_eq!(
            merge_active_observations(Some(""), &boundary, &activation),
            "obs-a"
        );
        assert_eq!(
            merge_active_observations(None, &boundary, &activation),
            "obs-a"
        );
        Ok(())
    }

    #[test]
    fn stored_chunk_rounds_tokens_and_omits_absent_optionals() {
        let ids = vec!["m1".to_owned()];
        let value = stored_chunk_json(&NewChunk {
            id: "ombuf-1",
            cycle_id: None,
            observations: "o",
            token_count: 10.6,
            message_ids: &ids,
            message_tokens: None,
            last_observed_at_iso: "2026-12-07T00:00:00.000Z",
            created_at_iso: "2026-12-07T00:00:01.000Z",
            suggested_continuation: None,
            current_task: Some("t"),
            thread_title: None,
        });
        assert_eq!(
            value,
            json!({
                "id": "ombuf-1",
                "observations": "o",
                "tokenCount": 11,
                "messageIds": ["m1"],
                "messageTokens": 0,
                "lastObservedAt": "2026-12-07T00:00:00.000Z",
                "createdAt": "2026-12-07T00:00:01.000Z",
                "currentTask": "t"
            })
        );
    }
}
