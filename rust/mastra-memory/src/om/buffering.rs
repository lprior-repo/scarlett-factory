//! Async buffering and activation for observational memory, as pure state transitions.
//!
//! Port of `@mastra/memory` `dist/src-CHDmfrJu.js:33265-33319` (`isAsyncObservationEnabled`,
//! `shouldTriggerAsyncObservation`) and of the PG adapter in `@mastra/pg` `dist/index.js:15934-16125`
//! (`appendBufferedObservations`, `activateBufferedObservations`), which is what the shipped
//! original runs. Locks, SQL, and the in-process coordinator maps stay with the caller. Everything
//! here decides or computes from values the caller passes in. Timestamps are epoch milliseconds,
//! parsed by the caller with the JS `Date` parser.

use serde_json::{Map, Value};

use super::thresholds::js_round;

/// One persisted entry of `bufferedObservationChunks`.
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

/// A persisted chunk that cannot be read as a `BufferedChunk`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MalformedChunk {
    pub index: usize,
    pub field: &'static str,
}

/// `JSON.parse` of the column, then `Array.isArray(parsed) ? parsed : []`: anything that is not an
/// array reads as no chunks. An element missing a required field is an error, because the JS
/// reads that field unconditionally when it activates.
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

/// `refreshedWeights` in `activateBufferedObservations`: a chunk whose id appears in `refreshed`
/// takes that entry's `messageTokens`, even when it is `undefined`. Later entries win, as in a
/// JS `Map` built from an array.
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

/// `isBufferedChunkCoveredByCursor`: a chunk observed at or before the cursor (within 1 ms) is
/// already in the active observations.
pub fn is_buffered_chunk_covered_by_cursor(
    chunk_last_observed_ms: i64,
    cursor_ms: Option<i64>,
) -> bool {
    cursor_ms.is_some_and(|cursor| cursor >= chunk_last_observed_ms - 1)
}

/// The dedupe in `appendBufferedObservations`: the append is skipped when a persisted chunk has
/// the same `cycleId`, or when the new chunk is already covered by the record's cursor.
pub fn should_append_buffered_chunk(
    existing: &[BufferedChunk],
    cycle_id: Option<&str>,
    last_observed_at_ms: i64,
    cursor_ms: Option<i64>,
) -> bool {
    let duplicate = existing.iter().any(|c| c.cycle_id.as_deref() == cycle_id);
    !duplicate && !is_buffered_chunk_covered_by_cursor(last_observed_at_ms, cursor_ms)
}

/// Inputs to `shouldTriggerAsyncObservation` that the JS reads from the record and the in-process
/// coordinator maps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriggerInput {
    pub current_tokens: f64,
    /// `observationConfig.bufferTokens`, resolved to an absolute count. `None` disables buffering.
    pub buffer_tokens: Option<f64>,
    pub message_tokens_threshold: Option<f64>,
    /// `record.lastBufferedAtTokens ?? 0`.
    pub db_boundary_tokens: f64,
    /// The in-process `lastBufferedBoundary` for this key, `?? 0`.
    pub mem_boundary_tokens: f64,
    /// An observation op is running, or an async buffer is already in flight for this key.
    pub in_flight: bool,
}

/// `shouldTriggerAsyncObservation`: fires when the token count crosses a new `bufferTokens`
/// interval past the last buffered boundary. Once the count reaches the ramp point
/// (`threshold - 1.1 * bufferTokens`), the interval halves.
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

/// `messageTokensThreshold`, `activationRatio`, and `forceMaxActivation` as the activation reads them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActivationPolicy {
    pub message_tokens_threshold: f64,
    pub activation_ratio: f64,
    pub force_max_activation: bool,
}

/// How many leading chunks to activate, from the `selectChunksToActivate` branch in
/// `activateBufferedObservations`. Returns 0 only for an empty slice.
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

/// The result of one activation, with everything the adapter needs to write the record.
#[derive(Clone, Debug, PartialEq)]
pub struct Activation {
    pub chunks_activated: usize,
    /// Activated observations joined with `\n\n`.
    pub observations: String,
    /// `Math.round(sum tokenCount)`, added to `observationTokenCount`.
    pub observation_tokens: f64,
    /// `Math.round(sum messageTokens)`, subtracted from `pendingMessageTokens` (floored at 0).
    pub message_tokens: f64,
    pub pending_message_tokens_after: f64,
    pub message_count: usize,
    pub cycle_ids: Vec<String>,
    pub message_ids: Vec<String>,
    /// The boundary timestamp: the caller's `lastObservedAt`, else the newest activated chunk's.
    pub boundary_ms: i64,
    /// `max(record cursor, boundary)`, written to `lastObservedAt` and `lastObservedAtZ`.
    pub new_cursor_ms: i64,
    pub suggested_continuation: Option<String>,
    pub current_task: Option<String>,
}

/// Activates the leading chunks of `chunks` (already refreshed with `apply_refreshed_message_tokens`).
/// Returns `None` when there are no chunks, which the JS reports as an empty result.
/// `now_ms` is the injected clock read the JS takes as its fallback boundary.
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
    // The JS reads `new Date()` when the latest chunk has no `lastObservedAt`.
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

/// The separator the PG adapter writes between active observations: `\n\n--- message boundary (<iso>) ---\n\n`.
pub fn message_boundary(iso_at: &str) -> String {
    format!("\n\n--- message boundary ({iso_at}) ---\n\n")
}

/// `getMaxMessageTimestamp`: the latest `createdAt` among the messages, skipping absent and epoch (falsy) values,
/// or `now_ms` when none is set. Inputs are epoch milliseconds, `None` when the message has no `createdAt`.
pub fn max_message_timestamp_ms(created_ms: &[Option<i64>], now_ms: i64) -> i64 {
    created_ms
        .iter()
        .flatten()
        .copied()
        .filter(|ms| *ms > 0)
        .max()
        .unwrap_or(now_ms)
}

/// `AsyncBufferObservationStrategy.process`: empty observations are stamped `now_ms` (`new Date()`); otherwise the
/// stamp is one millisecond after the newest message (`maxTs + 1`).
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

/// `wrapObservations` in resource scope: the boundary written before a new thread section is `lastObservedAt`,
/// or `now_ms` (`new Date()`) when absent.
pub fn resource_section_boundary_ms(last_observed_ms: Option<i64>, now_ms: i64) -> i64 {
    last_observed_ms.unwrap_or(now_ms)
}

/// `activeObservations`: when the existing text is non-empty, the boundary and then the activated
/// observations are appended. Otherwise the activated observations are the whole text.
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

/// A new buffered chunk, as `appendBufferedObservations` receives it.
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

/// A rounded token count as `JSON.stringify` writes it: an integral value is an integer, with no
/// `.0`, so the stored bytes and the `jsonb` readback match the dist.
fn js_json_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// The JSON object the PG adapter appends to `bufferedObservationChunks` (`@mastra/pg` `dist/index.js:15934-15946`).
/// Token counts are rounded at write time, `messageTokens` defaults to 0, and absent optional
/// fields are omitted, as `JSON.stringify` drops `undefined`.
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
        // Ramp point is 40000 - 1100 = 38900. Above it the interval is 500, so 38950 vs 38450 fires.
        // With the full 1000 interval, floor(38.95) == floor(38.45) and it would not.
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
        // floor = 500, target = 1200 - 500 = 700. Boundary 2 is 600 (under). Boundary 3 is 900
        // (over, overshoot 200 <= 475), but remaining 300 < 500, so the under boundary wins.
        assert_eq!(
            select_chunk_count(&[300.0, 300.0, 300.0, 300.0], 1200.0, policy()),
            2
        );
        // Boundary 3 is 1500 (over, overshoot 300 <= 475), remaining 200 < 500, so under (1000) wins.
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
        // Cursor 1001 covers a chunk observed at 1000 (cursor >= chunk - 1).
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

        // Target 900 - 500 = 400. Only chunk a (300.6) is activated, since the over boundary leaves
        // 299.2 < 500 remaining.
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
