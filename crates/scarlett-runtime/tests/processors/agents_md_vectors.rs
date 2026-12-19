use std::io;

use scarlett_runtime::processors::agents_md::AgentsMdInjector;
use scarlett_runtime::processors::agents_md::estimate::estimate_tokens;
use scarlett_runtime::processors::agents_md::fs::InstructionFs;
use scarlett_runtime::processors::agents_md::xml::render;
use serde_json::{Map, Value};

const VECTORS: &str = include_str!("vectors/agents-md-vectors.json");

type TestResult = Result<(), String>;

struct VirtualFs(Map<String, Value>);

impl InstructionFs for VirtualFs {
    fn path_exists(&self, path: &str) -> bool {
        self.0.contains_key(path)
    }

    fn is_directory(&self, path: &str) -> bool {
        self.0.get(path).and_then(|node| node["kind"].as_str()) == Some("dir")
    }

    fn read_file(&self, path: &str) -> io::Result<String> {
        match self.0.get(path) {
            Some(node) if node["kind"] == "file" => {
                Ok(node["text"].as_str().unwrap_or_default().to_owned())
            }
            _ => Err(io::Error::new(io::ErrorKind::NotFound, path.to_owned())),
        }
    }

    fn path_identity(&self, _path: &str) -> Option<String> {
        None
    }
}

fn vectors() -> Result<Value, String> {
    serde_json::from_str(VECTORS).map_err(|err| err.to_string())
}

fn array<'a>(value: &'a Value, what: &str) -> Result<&'a Vec<Value>, String> {
    value
        .as_array()
        .ok_or_else(|| format!("{what} is not an array"))
}

fn text<'a>(value: &'a Value, what: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{what} is not a string"))
}

fn run_case(input: &Value) -> Result<Vec<Value>, String> {
    let fs = VirtualFs(input["fs"].as_object().cloned().unwrap_or_default());
    let messages = array(&input["messages"], "messages")?.clone();
    let ignored: Vec<String> = input["ignored"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let base = input["basePath"].as_str();
    let mut injector = AgentsMdInjector::new(&fs, "/".to_owned());
    injector.reminder_text = input["reminderText"].as_str().map(str::to_owned);
    injector.max_tokens = input["maxTokens"].as_u64().unwrap_or(1000) as usize;
    let emitted = injector.process(&messages, &ignored, base)?;
    Ok(emitted.into_iter().collect())
}

fn attribute_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

#[test]
fn injector_cases_match_dist() -> TestResult {
    let vectors = vectors()?;
    let cases = array(&vectors["cases"], "cases")?;
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let actual = run_case(&case["input"])?;
        assert_eq!(
            Value::Array(actual),
            case["expected"]["emitted"],
            "case: {name}"
        );
    }
    Ok(())
}

#[test]
fn estimator_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors["estimator"], "estimator")? {
        let input = text(&entry["text"], "text")?;
        let expected = entry["tokens"].as_u64().unwrap_or(u64::MAX) as usize;
        assert_eq!(estimate_tokens(input), expected, "text: {input:?}");
    }
    Ok(())
}

#[test]
fn markup_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors["markup"], "markup")? {
        let input = &entry["input"];
        let tag = text(&input["tagName"], "tagName")?;
        let attributes = input["attributes"]
            .as_object()
            .map(|map| {
                map.iter()
                    .map(|(key, value)| (key.clone(), attribute_text(value)))
                    .collect()
            })
            .unwrap_or_default();
        let contents = input["contents"].as_str().unwrap_or_default();
        let rendered = render(tag, &attributes, contents);
        if entry["threw"] == true {
            assert!(rendered.is_err(), "input: {input}");
            continue;
        }
        let actual = rendered?;
        assert_eq!(actual, text(&entry["markup"], "markup")?, "input: {input}");
    }
    Ok(())
}
