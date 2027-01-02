use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::super::native_raw_json;

/// Sends one finished response as the Responses API event sequence. The turn has
/// already run to completion, so the whole text arrives in one delta.
pub(super) fn reply(finished: Value, headers: &HeaderMap) -> Response {
    let mut response = native_raw_json(
        StatusCode::OK,
        axum::body::Body::from(sequence(finished)),
        headers,
    );
    let fields = response.headers_mut();
    fields.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    fields.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    fields.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    fields.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

fn sequence(finished: Value) -> String {
    let mut stream = String::new();
    let mut number = 1_u64;
    let mut send = |kind: &str, mut event: Value| {
        event["type"] = json!(kind);
        event["sequence_number"] = json!(number);
        number += 1;
        stream.push_str("event: ");
        stream.push_str(kind);
        stream.push_str("\ndata: ");
        stream.push_str(&event.to_string());
        stream.push_str("\n\n");
    };

    let mut opening = finished.clone();
    opening["status"] = json!("in_progress");
    opening["output"] = json!([]);
    for field in ["completed_at", "usage", "incomplete_details"] {
        opening[field] = Value::Null;
    }
    send("response.created", json!({"response":opening}));
    send("response.in_progress", json!({"response":opening}));

    for (output_index, item) in finished["output"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut started = item.clone();
        started["status"] = json!("in_progress");
        started["content"] = json!([]);
        send(
            "response.output_item.added",
            json!({"output_index":output_index,"item":started}),
        );
        for (content_index, part) in item["content"].as_array().into_iter().flatten().enumerate() {
            let at = json!({
                "item_id":item["id"],"output_index":output_index,"content_index":content_index
            });
            let event = |fields: Value| {
                let mut event = at.clone();
                if let (Some(event), Value::Object(fields)) = (event.as_object_mut(), fields) {
                    event.extend(fields);
                }
                event
            };
            let field = if part["type"] == "refusal" {
                "refusal"
            } else {
                "text"
            };
            let mut empty = part.clone();
            empty[field] = json!("");
            send("response.content_part.added", event(json!({"part":empty})));
            let (delta, done, finished_text) = if field == "refusal" {
                (
                    "response.refusal.delta",
                    "response.refusal.done",
                    json!({"refusal":part[field]}),
                )
            } else {
                (
                    "response.output_text.delta",
                    "response.output_text.done",
                    json!({"text":part[field]}),
                )
            };
            send(delta, event(json!({"delta":part[field]})));
            send(done, event(finished_text));
            send("response.content_part.done", event(json!({"part":part})));
        }
        send(
            "response.output_item.done",
            json!({"output_index":output_index,"item":item}),
        );
    }
    send("response.completed", json!({"response":finished}));
    stream
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    fn events(finished: Value) -> Vec<Value> {
        super::sequence(finished)
            .split("\n\n")
            .filter(|frame| !frame.is_empty())
            .map(|frame| {
                let (name, data) = frame.split_once('\n').expect("event and data lines");
                let data: Value =
                    serde_json::from_str(data.strip_prefix("data: ").expect("data line"))
                        .expect("JSON event");
                assert_eq!(name.strip_prefix("event: "), data["type"].as_str());
                data
            })
            .collect()
    }

    fn finished(status: &str, part: Value) -> Value {
        json!({
            "id":"msg_1","status":status,"completed_at":10,"usage":{"total_tokens":3},
            "incomplete_details":null,
            "output":[{"id":"msg_1","type":"message","status":status,"content":[part]}]
        })
    }

    #[test]
    fn text_with_line_breaks_survives_and_events_are_numbered_in_order() {
        let body = finished(
            "completed",
            json!({"type":"output_text","text":"one\n\ntwo","annotations":[],"logprobs":[]}),
        );
        let events = events(body.clone());
        let kinds: Vec<_> = events
            .iter()
            .filter_map(|event| event["type"].as_str())
            .collect();
        assert_eq!(
            kinds,
            [
                "response.created",
                "response.in_progress",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.done",
                "response.content_part.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event["sequence_number"], index + 1);
        }
        assert!(events[5].get("logprobs").is_none());
        assert_eq!(events[0]["response"]["status"], "in_progress");
        assert_eq!(events[0]["response"]["output"], json!([]));
        assert_eq!(events[0]["response"]["usage"], Value::Null);
        assert_eq!(events[4]["delta"], "one\n\ntwo");
        assert_eq!(events[8]["response"], body);
    }

    #[test]
    fn refusals_and_cut_off_replies_use_their_own_events() {
        let refused = events(finished(
            "completed",
            json!({"type":"refusal","refusal":"No."}),
        ));
        assert_eq!(refused[4]["type"], "response.refusal.delta");
        assert_eq!(refused[4]["delta"], "No.");
        assert_eq!(refused[5]["refusal"], "No.");
        let cut = events(finished(
            "incomplete",
            json!({"type":"output_text","text":"par"}),
        ));
        assert_eq!(cut[8]["type"], "response.completed");
        assert_eq!(cut[8]["response"]["status"], "incomplete");
    }

    #[test]
    fn reply_uses_the_upstream_stream_headers() {
        let response = super::reply(
            finished("completed", json!({"type":"output_text","text":"done"})),
            &axum::http::HeaderMap::new(),
        );
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            "text/event-stream; charset=utf-8"
        );
        assert_eq!(
            response.headers()[axum::http::header::CONNECTION],
            "keep-alive"
        );
        assert_eq!(response.headers()["x-accel-buffering"], "no");
    }
}
