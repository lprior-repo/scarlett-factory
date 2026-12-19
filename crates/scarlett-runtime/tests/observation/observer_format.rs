use scarlett_runtime::memory::om::message::OmMessage;
use scarlett_runtime::observation::observe::observer_format::{
    ObserverLine, ObserverLineContext, ToolCallKey, ToolSignature, create_tool_formatting_state,
    format_observer_lines,
};
use scarlett_runtime::observation::observe::observer_truncate::{
    format_tool_result_for_observer, maybe_truncate, tool_error_text_to_string,
    truncate_string_by_tokens,
};
use scarlett_runtime::observation::observe::tool_arguments::format_observer_tool_arguments;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn vectors() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("fixtures/observer-format-dist-vectors.json"))
}

fn cases<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing array {key}"))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string {key}"))
}

fn optional_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn context_from(value: &Value) -> ObserverLineContext {
    ObserverLineContext {
        previous_date: optional_text(value, "previousDate").map(str::to_owned),
        previous_time: optional_text(value, "previousTime").map(str::to_owned),
    }
}

fn loc(value: &Value) -> Result<(usize, usize), String> {
    let pair = value
        .as_array()
        .ok_or_else(|| "loc is not an array".to_owned())?;
    let index = |i: usize| {
        pair.get(i)
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .ok_or_else(|| "loc entry is not an index".to_owned())
    };
    Ok((index(0)?, index(1)?))
}

#[test]
fn format_observer_lines_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "formatObserverLines")? {
        let name = text(case, "name")?;
        let raw_lines = cases(case, "lines")?;
        let lines: Vec<ObserverLine<'_>> = raw_lines
            .iter()
            .map(|line| ObserverLine {
                date: optional_text(line, "date"),
                time: optional_text(line, "time"),
                title: optional_text(line, "title").unwrap_or(""),
                body: optional_text(line, "body").unwrap_or(""),
                always_show_time: line
                    .get("alwaysShowTime")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
            .collect();
        let (rendered, out) = format_observer_lines(&lines, &context_from(&case["context"]));
        assert_eq!(rendered, text(case, "text")?, "text for {name}");
        let expected_out = &case["outContext"];
        assert_eq!(
            out.previous_date.as_deref(),
            optional_text(expected_out, "previousDate"),
            "previousDate for {name}"
        );
        assert_eq!(
            out.previous_time.as_deref(),
            optional_text(expected_out, "previousTime"),
            "previousTime for {name}"
        );
    }
    Ok(())
}

fn messages_from(case: &Value) -> Result<Vec<OmMessage>, String> {
    cases(case, "messages")?
        .iter()
        .map(|message| {
            Ok(OmMessage {
                id: text(message, "id")?.to_owned(),
                role: text(message, "role")?.to_owned(),
                message_type: None,
                created_at_ms: message["createdAt"].as_i64(),
                content: message.get("content").cloned().unwrap_or(Value::Null),
            })
        })
        .collect()
}

#[test]
fn mixed_tool_history_matches_the_installed_observer_request() -> TestResult {
    let capture: Value = serde_json::from_str(include_str!("fixtures/observer-tool-history.json"))?;
    let messages = messages_from(&capture)?;
    let mut request = scarlett_runtime::observation::observe::request::text_request_for_messages(
        &messages,
        Some("UTC"),
        None,
        None,
    )
    .ok_or("tool history rejected")?;
    request
        .user_content
        .pop()
        .ok_or("missing task instructions")?;
    assert_eq!(json!(request.user_content), capture["expected"]);
    Ok(())
}

#[test]
fn tool_formatting_state_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "toolFormattingState")? {
        let name = text(case, "name")?;
        let messages = messages_from(case)?;
        let state = create_tool_formatting_state(&messages);

        assert_eq!(
            (state.emitted_calls.len(), state.emitted_outcomes.len()),
            (0, 0),
            "emitted state at creation for {name}"
        );
        assert_eq!(
            state.emitted_calls.len() as u64,
            case["emittedCallCount"].as_u64().unwrap_or(0),
            "emittedCallCount for {name}"
        );

        let expected_occurrences = cases(case, "occurrences")?;
        assert_eq!(
            state.occurrences.len(),
            expected_occurrences.len(),
            "occurrence count for {name}"
        );
        for entry in expected_occurrences {
            let parts = entry.as_array().ok_or("occurrence is not an array")?;
            let key = (
                parts[0].as_u64().ok_or("bad message index")? as usize,
                parts[1].as_u64().ok_or("bad part index")? as usize,
            );
            let occurrence = parts[2].as_u64().ok_or("bad occurrence")? as usize;
            assert_eq!(
                state.occurrences.get(&key),
                Some(&occurrence),
                "occurrence {key:?} for {name}"
            );
        }

        let expected_exchanges = cases(case, "exchanges")?;
        assert_eq!(
            state.exchanges.len(),
            expected_exchanges.len(),
            "exchange count for {name}"
        );
        for expected in expected_exchanges {
            let tool_call_id = text(expected, "toolCallId")?;
            let key = ToolCallKey::of(&json!({ "toolCallId": tool_call_id }));
            let exchange = state
                .exchanges
                .get(&key)
                .ok_or_else(|| format!("missing exchange {tool_call_id} for {name}"))?;
            assert_eq!(
                exchange.first_occurrence as u64,
                expected["firstOccurrence"]
                    .as_u64()
                    .ok_or("bad firstOccurrence")?,
                "firstOccurrence {tool_call_id} for {name}"
            );
            match (&expected["signature"], exchange.signature) {
                (Value::Null, None) => {}
                (signature, Some(ToolSignature::Terminal)) if signature["kind"] == "terminal" => {}
                (signature, Some(ToolSignature::Call { loc: actual, .. }))
                    if signature["kind"] == "call" =>
                {
                    assert_eq!(
                        actual,
                        loc(&signature["loc"])?,
                        "call signature {tool_call_id} for {name}"
                    );
                }
                (expected, actual) => {
                    return Err(format!(
                        "signature {tool_call_id} for {name}: expected {expected}, got {actual:?}"
                    )
                    .into());
                }
            }
            match (&expected["terminal"], exchange.terminal) {
                (Value::Null, None) => {}
                (terminal, Some(actual)) if !terminal.is_null() => {
                    assert_eq!(
                        actual.loc,
                        loc(&terminal["loc"])?,
                        "terminal loc {tool_call_id} for {name}"
                    );
                    assert_eq!(
                        actual.occurrence as u64,
                        terminal["occurrence"]
                            .as_u64()
                            .ok_or("bad terminal occurrence")?,
                        "terminal occurrence {tool_call_id} for {name}"
                    );
                }
                (expected, actual) => {
                    return Err(format!(
                        "terminal {tool_call_id} for {name}: expected {expected}, got {actual:?}"
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn maybe_truncate_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "maybeTruncate")? {
        let max_len = case
            .get("maxLen")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        assert_eq!(
            maybe_truncate(text(case, "text")?, max_len),
            text(case, "expected")?,
            "maybeTruncate {}",
            text(case, "name")?
        );
    }
    Ok(())
}

#[test]
fn truncate_string_by_tokens_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "truncateStringByTokens")? {
        let max_tokens = case["maxTokens"].as_u64().ok_or("bad maxTokens")?;
        assert_eq!(
            truncate_string_by_tokens(text(case, "text")?, max_tokens),
            text(case, "expected")?,
            "truncateStringByTokens {}",
            text(case, "name")?
        );
    }
    Ok(())
}

#[test]
fn tool_result_for_observer_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "toolResultForObserver")? {
        let max_tokens = case.get("maxTokens").and_then(Value::as_u64);
        assert_eq!(
            format_tool_result_for_observer(&case["value"], max_tokens),
            text(case, "expected")?,
            "toolResultForObserver {}",
            text(case, "name")?
        );
    }
    Ok(())
}

#[test]
fn tool_error_text_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "toolErrorText")? {
        assert_eq!(
            tool_error_text_to_string(case.get("errorText")),
            text(case, "expected")?,
            "toolErrorText {}",
            text(case, "name")?
        );
    }
    Ok(())
}

#[test]
fn tool_arguments_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for case in cases(&vectors, "toolArguments")? {
        let name = text(case, "name")?;
        let args: Option<Value> = match case.get("argsJson").and_then(Value::as_str) {
            Some(raw) => Some(serde_json::from_str(raw)?),
            None => None,
        };
        let max_characters = case
            .get("maxCharacters")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        assert_eq!(
            format_observer_tool_arguments(args.as_ref(), max_characters),
            text(case, "expected")?,
            "toolArguments {name}"
        );
    }
    Ok(())
}
