use serde_json::Value;

pub fn data_events(body: &str) -> Result<Vec<Value>, serde_json::Error> {
    let mut out = Vec::new();
    for line in body.lines() {
        let Some(payload) = line.strip_prefix("data: ") else {
            continue;
        };
        if payload == "[DONE]" {
            continue;
        }
        out.push(serde_json::from_str(payload)?);
    }
    Ok(out)
}
