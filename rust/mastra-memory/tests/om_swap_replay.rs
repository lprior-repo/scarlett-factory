//! Replays `parity/om/swap.json`, captured from `swapBufferedToActive` and
//! `appendBufferedObservations` in the pinned `@mastra/pg` dist by `parity/om/gen_om_swap.mjs`
//! against a real Postgres, against `mastra_memory::om::buffering`.
//! Each case's `before` row is the stored chunk list the Rust side parses; its `after` row is what
//! the dist wrote back. The clock is the injected `now_ms`, frozen to the fixture's `FIXED_NOW`.
use std::error::Error;

use mastra_memory::om::buffering::{
    ActivationPolicy, NewChunk, activate, merge_active_observations, parse_buffered_chunks,
    should_append_buffered_chunk, stored_chunk_json,
};
use serde_json::Value;

const CASES: &str = include_str!("../parity/om/swap.json");
const FIXED_NOW: &str = "2026-12-01T12:00:00.000Z";
const MESSAGE_TOKENS_THRESHOLD: f64 = 1000.0;
const ACTIVATION_RATIO: f64 = 0.6;

/// Epoch milliseconds for the `YYYY-MM-DDTHH:MM:SS.mmmZ` form the dist writes.
fn iso_ms(text: &str) -> Option<i64> {
    let field = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    if text.len() != 24 || text.get(4..5)? != "-" || text.get(23..24)? != "Z" {
        return None;
    }
    let year = field(0..4)?;
    let month = field(5..7)?;
    let day = field(8..10)?;
    let hour = field(11..13)?;
    let minute = field(14..16)?;
    let second = field(17..19)?;
    let millis = field(20..23)?;
    // Howard Hinnant's `days_from_civil`, proleptic Gregorian.
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis)
}

fn number(value: &Value) -> Result<f64, Box<dyn Error>> {
    value
        .as_f64()
        .ok_or_else(|| format!("expected a number, got {value}").into())
}

fn optional_ms(value: &Value) -> Result<Option<i64>, Box<dyn Error>> {
    match value.as_str() {
        None => Ok(None),
        Some(text) => iso_ms(text)
            .map(Some)
            .ok_or_else(|| format!("unparsable timestamp {text}").into()),
    }
}

fn ensure(
    name: &str,
    what: &str,
    got: impl std::fmt::Debug,
    want: impl std::fmt::Debug,
) -> Result<(), Box<dyn Error>> {
    let got_text = format!("{got:?}");
    let want_text = format!("{want:?}");
    if got_text == want_text {
        Ok(())
    } else {
        Err(format!("{name}: {what}: rust={got_text} dist={want_text}").into())
    }
}

fn array_len(value: &Value) -> usize {
    value.as_array().map_or(0, Vec::len)
}

fn cases() -> Result<Vec<Value>, Box<dyn Error>> {
    Ok(serde_json::from_str(CASES)?)
}

#[test]
fn swap_matches_dist_on_real_postgres() -> Result<(), Box<dyn Error>> {
    let cases = cases()?;
    let swaps: Vec<&Value> = cases
        .iter()
        .filter(|c| c["kind"].as_str() == Some("swap"))
        .collect();
    if swaps.is_empty() {
        return Err("no swap cases captured".into());
    }
    let now_ms = iso_ms(FIXED_NOW).ok_or("bad FIXED_NOW")?;

    for case in swaps {
        let name = case["name"].as_str().ok_or("case needs a name")?;
        let input = &case["input"];
        let before = &case["before"];
        let after = &case["after"];
        let result = &case["result"];

        let chunks = parse_buffered_chunks(&before["bufferedObservationChunks"], iso_ms)
            .map_err(|e| format!("{name}: chunk {} field {}", e.index, e.field))?;
        let pending = number(&input["pendingMessageTokens"])?;
        let policy = ActivationPolicy {
            message_tokens_threshold: MESSAGE_TOKENS_THRESHOLD,
            activation_ratio: ACTIVATION_RATIO,
            force_max_activation: input["forceMaxActivation"].as_bool().unwrap_or(false),
        };
        let input_last = optional_ms(&input["lastObservedAt"])?;
        let record_cursor = optional_ms(&before["lastObservedAt"])?;

        let activation = activate(&chunks, pending, policy, input_last, record_cursor, now_ms);
        let want_activated = usize::try_from(
            result["chunksActivated"]
                .as_u64()
                .ok_or("chunksActivated must be a count")?,
        )?;

        let Some(act) = activation else {
            ensure(name, "chunksActivated", 0_usize, want_activated)?;
            continue;
        };

        ensure(
            name,
            "chunksActivated",
            act.chunks_activated,
            want_activated,
        )?;
        ensure(
            name,
            "observationTokensActivated",
            act.observation_tokens,
            number(&result["observationTokensActivated"])?,
        )?;
        ensure(
            name,
            "messageTokensActivated",
            act.message_tokens,
            number(&result["messageTokensActivated"])?,
        )?;
        let cycle_ids: Vec<&str> = act.cycle_ids.iter().map(String::as_str).collect();
        let want_cycles: Vec<&str> = result["activatedCycleIds"]
            .as_array()
            .ok_or("activatedCycleIds must be an array")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        ensure(name, "activatedCycleIds", cycle_ids, want_cycles)?;
        ensure(
            name,
            "observations",
            act.observations.as_str(),
            result["observations"].as_str().unwrap_or(""),
        )?;

        // The stored row after the swap: observation total, pending tokens, cursor, and chunk count.
        ensure(
            name,
            "observationTokenCount",
            number(&before["observationTokenCount"])? + act.observation_tokens,
            number(&after["observationTokenCount"])?,
        )?;
        ensure(
            name,
            "pendingMessageTokens",
            act.pending_message_tokens_after,
            number(&after["pendingMessageTokens"])?,
        )?;
        ensure(
            name,
            "lastObservedAt",
            Some(act.new_cursor_ms),
            optional_ms(&after["lastObservedAt"])?,
        )?;
        let merged = merge_active_observations(before["activeObservations"].as_str(), "", &act);
        ensure(
            name,
            "activeObservations",
            merged.as_str(),
            after["activeObservations"].as_str().unwrap_or(""),
        )?;
        ensure(
            name,
            "remaining buffered chunks",
            array_len(&before["bufferedObservationChunks"]).checked_sub(act.chunks_activated),
            Some(array_len(&after["bufferedObservationChunks"])),
        )?;
    }
    Ok(())
}

#[test]
fn append_matches_dist_on_real_postgres() -> Result<(), Box<dyn Error>> {
    let cases = cases()?;
    let appends: Vec<&Value> = cases
        .iter()
        .filter(|c| c["kind"].as_str() == Some("append"))
        .collect();
    if appends.is_empty() {
        return Err("no append cases captured".into());
    }

    for case in appends {
        let name = case["name"].as_str().ok_or("case needs a name")?;
        let input = &case["input"]["chunk"];
        let before = &case["before"];
        let after = &case["after"];
        let want_persisted = case["result"]["appended"]["persisted"]
            .as_bool()
            .ok_or("persisted must be a bool")?;

        let existing = parse_buffered_chunks(&before["bufferedObservationChunks"], iso_ms)
            .map_err(|e| format!("{name}: chunk {} field {}", e.index, e.field))?;
        let cycle_id = input["cycleId"].as_str();
        let last_ms =
            optional_ms(&input["lastObservedAt"])?.ok_or("append needs lastObservedAt")?;
        let persist = should_append_buffered_chunk(
            &existing,
            cycle_id,
            last_ms,
            optional_ms(&before["lastObservedAt"])?,
        );
        ensure(name, "persisted", persist, want_persisted)?;

        let stored_after = after["bufferedObservationChunks"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if persist {
            let stored = stored_after
                .last()
                .ok_or("persisted append leaves no stored chunk")?;
            let message_ids: Vec<String> = input["messageIds"]
                .as_array()
                .ok_or("messageIds must be an array")?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            // The id and createdAt come from the dist's clock and random id; the rest is the input.
            let new_chunk = NewChunk {
                id: stored["id"].as_str().ok_or("stored chunk needs an id")?,
                cycle_id,
                observations: input["observations"].as_str().unwrap_or(""),
                token_count: number(&input["tokenCount"])?,
                message_ids: &message_ids,
                message_tokens: input["messageTokens"].as_f64(),
                last_observed_at_iso: input["lastObservedAt"].as_str().unwrap_or(""),
                created_at_iso: stored["createdAt"]
                    .as_str()
                    .ok_or("stored chunk needs createdAt")?,
                suggested_continuation: input["suggestedContinuation"].as_str(),
                current_task: input["currentTask"].as_str(),
                thread_title: None,
            };
            // Value equality, not debug text: PG jsonb reorders object keys.
            let rust_stored = stored_chunk_json(&new_chunk);
            if rust_stored != *stored {
                return Err(
                    format!("{name}: stored chunk: rust={rust_stored} dist={stored}").into(),
                );
            }
        }
        ensure(
            name,
            "buffered chunks after",
            stored_after.len(),
            array_len(&before["bufferedObservationChunks"]) + usize::from(persist),
        )?;
    }
    Ok(())
}
