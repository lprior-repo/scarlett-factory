//! Notices a model that keeps making the same tool calls.
//!
//! Ported from Pebble (`pebble-coding-agent/src/loop_detection.rs`, MIT,
//! `lithoscomputer/pebble` at 9a4a14e8). Every group in the window must match,
//! so a tool called again with different arguments is progress, not a loop.

use serde_json::Value;

/// The longest cycle to look for, in rounds.
const MAX_CYCLE: usize = 3;
/// How many rounds with tool calls to look back over. Pebble uses 10. A
/// smaller window warns a local model sooner.
const WINDOW: usize = 6;

pub(super) const WARNING: &str = "You are repeating the same tool calls, and they will return the \
same results. Use what you already have and try a different approach.";

/// Whether the latest rounds repeat a cycle of one, two or three rounds.
/// `chat` holds OpenAI-format messages and ends with tool results.
pub(super) fn is_looping(chat: &[Value]) -> bool {
    let mut rounds: Vec<Vec<(&str, &str)>> = chat
        .iter()
        .rev()
        .filter_map(|message| message["tool_calls"].as_array())
        .take(WINDOW)
        .map(|calls| calls.iter().map(signature).collect())
        .collect();
    rounds.reverse();
    (1..=MAX_CYCLE).any(|length| {
        rounds.len() >= length * 2
            && rounds
                .rchunks_exact(length)
                .all(|group| group.iter().eq(rounds[rounds.len() - length..].iter()))
    })
}

fn signature(call: &Value) -> (&str, &str) {
    let function = &call["function"];
    let text = |key: &str| function[key].as_str().unwrap_or_default();
    (text("name"), text("arguments"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn chat(rounds: &[(&str, &str)]) -> Vec<Value> {
        let mut chat = vec![json!({"role":"user","content":"go"})];
        for (index, (name, arguments)) in rounds.iter().enumerate() {
            let id = format!("call-{index}");
            chat.push(json!({"role":"assistant","content":null,"tool_calls":[
                {"id":id,"type":"function","function":{"name":name,"arguments":arguments}}]}));
            chat.push(json!({"role":"tool","tool_call_id":id,"content":"same"}));
        }
        chat
    }

    #[test]
    fn repeated_cycles_are_loops() {
        let (a, b, c) = (("read", "a"), ("read", "b"), ("test", "c"));
        for rounds in [
            vec![a, a],
            vec![a, b, a, b],
            vec![a, b, c, a, b, c],
            vec![c, a, a, a, a, a, a],
        ] {
            assert!(is_looping(&chat(&rounds)), "{rounds:?}");
        }
    }

    #[test]
    fn different_calls_are_progress() {
        let (a, b, c) = (("read", "a"), ("read", "b"), ("test", "c"));
        for rounds in [
            vec![],
            vec![a],
            vec![a, b],
            vec![a, b, a],
            vec![c, a, c, b],
            vec![a, b, b],
        ] {
            assert!(!is_looping(&chat(&rounds)), "{rounds:?}");
        }
    }
}
