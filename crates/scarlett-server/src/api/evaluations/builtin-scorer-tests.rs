use super::*;

#[test]
fn lexical_scores_count_unicode_characters_and_distinct_words() {
    let empty = Value::Null;
    assert_eq!(answer_similarity(&empty, &json!("ab"), &json!("xy")), Some(0.0));
    assert_eq!(edit_similarity(&empty, &json!("雪日"), &json!("雪月")), Some(0.5));
    let a = json!("Été, été soleil");
    let b = json!("été pluie");
    assert_eq!(content_similarity(&empty, &a, &b), Some(1.0 / 3.0));
    assert_eq!(completeness(&empty, &a, &b), Some(0.5));
    assert_eq!(keyword_coverage(&empty, &a, &json!(["été soleil", "ÉTÉ soleil", "sol"])), Some(0.5));
    assert_eq!(checks(&json!({"checks":{"contains":"été", "json":true}}), &a, &empty), Some(0.5));
}

#[test]
fn calls_match_once_and_trajectory_preserves_order() {
    let actual = json!([{"name":"read","args":{"key":1}}, "write"]);
    let wanted = json!(["write", {"name":"read","args":{"key":1}}]);
    assert_eq!(trajectory(&Value::Null, &actual, &wanted), Some(0.0));
    assert_eq!(tool_accuracy(&Value::Null, &actual, &wanted), Some(1.0));
    assert_eq!(tool_accuracy(&Value::Null, &actual, &json!(["read","read"])), Some(0.5));
    assert_eq!(tool_accuracy(&Value::Null, &actual, &json!([{"name":"read","args":{"key":2}}])), Some(0.0));
}

#[test]
fn run_filter_and_message_extraction_respect_parts() {
    let messages = [json!({"parts":[{"type":"text","text":"雪"},{"type":"text","text":"月"}]})];
    assert!(filter_run(&json!({"contains":"雪","minMessages":1}), &messages));
    assert!(!filter_run(&json!({"contains":"日"}), &messages));
    assert!(!filter_run(&json!({"minMessages":2}), &messages));
    assert_eq!(live_answer(&messages)["text"], "雪月");
}

#[test]
fn live_answer_does_not_repeat_message_text_and_preserves_calls() {
    let messages = [
        json!({"text":"Hello world","parts":[{"type":"text","text":"Hello "},{"type":"text","text":"world"},{"type":"tool-invocation","toolInvocation":{"name":"read"}}]}),
        json!({"content":"!","parts":[{"type":"tool-search","name":"search"}]}),
    ];
    let answer = live_answer(&messages);
    assert_eq!(answer["text"], "Hello world!");
    assert_eq!(answer["toolCalls"], json!([{"name":"read"},{"type":"tool-search","name":"search"}]));
    assert_eq!(answer["steps"], answer["toolCalls"]);
}

#[tokio::test]
async fn missing_evidence_is_not_a_zero_score() {
    let definition = definition("org", "project", "textual-difference", None).unwrap();
    let missing = score(&definition, None, &Value::Null, &json!("  "), &json!("abc")).await;
    assert!(matches!(missing, Err(NOT_SCORABLE)));
    let (result, _) = score(&definition, None, &Value::Null, &json!("xyz"), &json!("abc")).await.unwrap();
    assert_eq!(result.score, 0.0);
}

#[tokio::test]
async fn local_scores_ignore_judge_prompt_size() {
    let input = json!({"padding":"x".repeat(70_000)});
    let local = definition("org", "project", "textual-difference", None).unwrap();
    let (result, _) = score(&local, None, &input, &json!("abc"), &json!("abc")).await.unwrap();
    assert_eq!(result.score, 1.0);
    let judge = definition("org", "project", "answer-relevancy", None).unwrap();
    assert!(matches!(score(&judge, None, &input, &json!("abc"), &Value::Null).await,
        Err("scoring input too large")));
}

#[test]
fn classifier_rejects_scores_for_a_different_class() {
    let input = json!({"classes":{"pass":{"score":1},"fail":{"score":0}}});
    let mut verdict = JudgeOutput { score: 0.0, reason: "pass".into() };
    assert_eq!(judge_score(Requirement::Classes, &input, &verdict), Err("invalid classifier score"));
    verdict.score = 1.0;
    assert_eq!(judge_score(Requirement::Classes, &input, &verdict), Ok(()));
    verdict.reason = NOT_SCORABLE.into();
    assert_eq!(judge_score(Requirement::Answer, &input, &verdict), Err(NOT_SCORABLE));
}

#[test]
fn malformed_judge_answers_are_rejected() {
    for invalid in ["not json", r#"{"score":"0.5","reason":"ok"}"#, r#"{"score":2,"reason":"ok"}"#,
                    r#"{"score":0.5,"reason":" "}"#] {
        assert!(super::super::parse_judgment(invalid, (0.0, 1.0)).is_err());
    }
    let result = super::super::parse_judgment(r#"{"score":0.25,"reason":"one of four"}"#, (0.0, 1.0)).unwrap();
    assert_eq!(result.score, 0.25);
}

#[tokio::test]
async fn rubric_prerequisites_reject_incomplete_evidence_before_model_use() {
    for id in ["answer-relevancy", "bias", "toxicity", "context-precision", "context-recall",
               "context-relevance", "faithfulness", "hallucination", "noise-sensitivity",
               "prompt-alignment", "summarization", "tone-consistency", "multi-turn-judge", "create-classifier-scorer"] {
        let def = definition("org", "project", id, None).unwrap();
        let missing = score(&def, None, &Value::Null, &Value::Null, &Value::Null).await;
        assert!(matches!(missing, Err(NOT_SCORABLE)), "{id}");
        let request = json!({"inputMessages":["first","second"],"context":["evidence"],
            "classes":{"good":{"score":1,"description":"complete"},"bad":{"score":0,"description":"absent"}}});
        let ready = score(&def, None, &request, &json!("answer"), &json!("expected")).await;
        assert!(matches!(ready, Err("judge unavailable")), "{id}");
    }
}
