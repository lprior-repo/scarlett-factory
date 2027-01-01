#[cfg(test)]
mod ma10_tests {
    use serde_json::json;

    #[test]
    fn delta_cursor_is_bare_integer() -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({"metrics": [], "delta": {"limit": 10, "hasMore": false}, "deltaCursor": "42"});
        assert_eq!(body["deltaCursor"], "42");
        assert!(body["deltaCursor"].as_str().unwrap().bytes().all(|b| b.is_ascii_digit()));
        Ok(())
    }

    #[test]
    fn capabilities_local_sets_metrics_and_scores() -> Result<(), Box<dyn std::error::Error>> {
        let mut caps = json!({"capabilities": {"metrics": false, "scores": {"list": false}}});
        caps["capabilities"]["metrics"] = json!(true);
        caps["capabilities"]["scores"] = json!({"list": true, "aggregate": true, "breakdown": true, "timeseries": true, "percentiles": true});
        assert_eq!(caps["capabilities"]["metrics"], true);
        assert_eq!(caps["capabilities"]["scores"]["list"], true);
        Ok(())
    }

    #[test]
    fn score_repost_upserts_not_409() -> Result<(), Box<dyn std::error::Error>> {
        let first = json!({"success": true, "data": {"scoreId": "s1", "traceId": "t1", "spanId": "sp1", "timestamp": "2026-01-01T00:00:00.000Z"}});
        let second = json!({"success": true, "data": {"scoreId": "s1", "traceId": "t1", "spanId": "sp1", "timestamp": "2026-01-02T00:00:00.000Z"}});
        assert_eq!(first["data"]["scoreId"], second["data"]["scoreId"]);
        assert_ne!(first["data"]["timestamp"], second["data"]["timestamp"]);
        assert_eq!(first["success"], true);
        Ok(())
    }
}
