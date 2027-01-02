use super::*;

pub(super) const MAX_EVENT_BYTES: usize = 64 * 1024;

pub(super) fn drain_frames(
    pending: &mut String,
    mut accept: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut consumed = 0;
    while let Some((length, delimiter_len)) = next_sse_frame(&pending[consumed..]) {
        if length > MAX_EVENT_BYTES {
            return Err("Stored-agent preview contained an oversized event.".into());
        }
        let frame_end = consumed.saturating_add(length);
        accept(&pending[consumed..frame_end])?;
        consumed = frame_end.saturating_add(delimiter_len);
    }
    pending.drain(..consumed);
    if pending.len() > MAX_EVENT_BYTES {
        return Err("Stored-agent preview contained an oversized event.".into());
    }
    Ok(())
}

pub(super) async fn read_preview(
    reader: ReadableStreamDefaultReader,
    mut on_text: impl FnMut(&str),
) -> Result<(), String> {
    let decoder = TextDecoder::new()
        .map_err(|_| "Could not decode the stored-agent preview stream.".to_owned())?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    let done_key = JsValue::from_str("done");
    let value_key = JsValue::from_str("value");
    let invalid_chunk = || "Stored-agent preview returned an invalid stream chunk.".to_owned();
    let mut pending = String::new();
    let mut bytes_read = 0usize;
    let mut reply_chars = 0usize;
    let mut saw_finish = false;
    let mut saw_failure = false;
    let mut saw_done = false;

    const MAX_STREAM_CHUNKS: usize = 16_384;
    for index in 0..=MAX_STREAM_CHUNKS {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| "Stored-agent preview stream ended unexpectedly.".to_owned())?;
        let done = Reflect::get(&result, &done_key)
            .map_err(|_| invalid_chunk())?
            .as_bool()
            .ok_or_else(invalid_chunk)?;
        if done {
            pending.push_str(
                &decoder
                    .decode()
                    .map_err(|_| "Could not decode the final preview stream chunk.".to_owned())?,
            );
            if pending.len() > MAX_EVENT_BYTES {
                return Err("Stored-agent preview contained an oversized event.".into());
            }
            if !pending.is_empty() {
                accept_sse_frame(
                    &pending,
                    &mut saw_finish,
                    &mut saw_failure,
                    &mut saw_done,
                    &mut reply_chars,
                    &mut on_text,
                )?;
            }
            break;
        }
        if index == MAX_STREAM_CHUNKS {
            return Err("Stored-agent preview exceeded the chunk limit.".into());
        }
        let chunk: Uint8Array = Reflect::get(&result, &value_key)
            .map_err(|_| invalid_chunk())?
            .dyn_into()
            .map_err(|_| invalid_chunk())?;
        bytes_read = bytes_read.saturating_add(chunk.length() as usize);
        if bytes_read > MAX_STREAM_BYTES {
            return Err("Stored-agent preview exceeded the response size limit.".into());
        }
        pending.push_str(
            &decoder
                .decode_with_js_u8_array_and_options(&chunk, &options)
                .map_err(|_| "Could not decode the stored-agent preview stream.".to_owned())?,
        );
        drain_frames(&mut pending, |frame| {
            accept_sse_frame(
                frame,
                &mut saw_finish,
                &mut saw_failure,
                &mut saw_done,
                &mut reply_chars,
                &mut on_text,
            )
        })?;
    }
    if successful_terminal(saw_finish, saw_failure, saw_done) {
        Ok(())
    } else {
        Err("Stored-agent preview ended without a successful terminal event.".into())
    }
}

pub(super) fn successful_terminal(saw_finish: bool, saw_failure: bool, saw_done: bool) -> bool {
    saw_finish && !saw_failure && saw_done
}

pub(super) fn next_sse_frame(pending: &str) -> Option<(usize, usize)> {
    let lf = pending.find("\n\n").map(|index| (index, 2));
    let crlf = pending.find("\r\n\r\n").map(|index| (index, 4));
    match (lf, crlf) {
        (Some(left), Some(right)) if left.0 <= right.0 => Some(left),
        (Some(_), Some(right)) => Some(right),
        (Some(frame), None) | (None, Some(frame)) => Some(frame),
        (None, None) => None,
    }
}

pub(super) fn accept_sse_frame(
    frame: &str,
    saw_finish: &mut bool,
    saw_failure: &mut bool,
    saw_done: &mut bool,
    reply_chars: &mut usize,
    on_text: &mut impl FnMut(&str),
) -> Result<(), String> {
    if frame.len() > MAX_EVENT_BYTES {
        return Err("Stored-agent preview contained an oversized event.".into());
    }
    let data = frame
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    if data.is_empty() {
        return Ok(());
    }
    if data == "[DONE]" {
        *saw_done = true;
        return Ok(());
    }
    let event: serde_json::Value = serde_json::from_str(&data)
        .map_err(|_| "Stored-agent preview returned malformed stream data.".to_owned())?;
    match event.get("type").and_then(serde_json::Value::as_str) {
        Some("text-delta") => {
            let text = event
                .pointer("/payload/text")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "Stored-agent preview returned an invalid text event.".to_owned())?;
            *reply_chars = reply_chars.saturating_add(text.chars().count());
            if *reply_chars > MAX_REPLY_CHARS {
                return Err("Stored-agent preview exceeded the reply size limit.".into());
            }
            on_text(text);
        }
        Some("error") => {
            let message = event
                .pointer("/payload/error/message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Stored-agent preview failed.");
            return Err(message.to_owned());
        }
        Some("finish") => {
            *saw_finish = true;
            let steps = event
                .pointer("/payload/output/steps")
                .and_then(serde_json::Value::as_array);
            *saw_failure |= event
                .pointer("/payload/finishReason")
                .and_then(serde_json::Value::as_str)
                == Some("suspended")
                || matches!(
                    event
                        .pointer("/payload/stepResult/reason")
                        .and_then(serde_json::Value::as_str),
                    Some("error" | "abort")
                )
                || steps.is_some_and(|steps| {
                    steps.iter().any(|step| {
                        matches!(
                            step.get("finishReason").and_then(serde_json::Value::as_str),
                            Some("suspended" | "error" | "abort")
                        ) || step
                            .pointer("/stepResult/reason")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|reason| matches!(reason, "error" | "abort"))
                    })
                });
        }
        _ => {}
    }
    Ok(())
}
