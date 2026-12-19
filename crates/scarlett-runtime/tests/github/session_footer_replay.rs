use std::error::Error;

use scarlett_runtime::github::session_footer::with_session_footer;
use serde_json::Value;

#[test]
fn session_footer_matches_installed_factory() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(include_str!("fixtures/session_footer.json"))?;
    for case in cases {
        let name = case["name"].as_str().ok_or("missing case name")?;
        let body = case["body"].as_str().ok_or("missing body")?;
        let url = case["url"].as_str().ok_or("missing URL")?;
        let expected = case["result"].as_str().ok_or("missing result")?;
        assert_eq!(with_session_footer(body, url), expected, "{name}");
    }
    Ok(())
}
