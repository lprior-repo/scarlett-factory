use super::*;

fn db_url() -> String {
    let port = std::env::var("REPLAY_PGPORT").unwrap_or_else(|_| "54339".to_owned());
    format!("postgres://factory@127.0.0.1:{port}/scarlett_rust_parity")
}

fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers
}

#[test]
fn v8_json_error_messages_match_the_original() {
    let cases: &[(&str, &str)] = &[
        (
            "{\"message\":\"x\"",
            "Expected ',' or '}' after property value in JSON at position 14 (line 1 column 15)",
        ),
        (
            "not json",
            "Unexpected token 'o', \"not json\" is not valid JSON",
        ),
        ("@", "Unexpected token '@', \"@\" is not valid JSON"),
        (
            "@123456789012345",
            "Unexpected token '@', \"@123456789012345\" is not valid JSON",
        ),
        (
            "{",
            "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
        ),
        (
            "{a:1}",
            "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
        ),
        (
            "{\"a\"",
            "Expected ':' after property name in JSON at position 4 (line 1 column 5)",
        ),
        (
            "{\"a\"}",
            "Expected ':' after property name in JSON at position 4 (line 1 column 5)",
        ),
        (
            "{\"a\":1",
            "Expected ',' or '}' after property value in JSON at position 6 (line 1 column 7)",
        ),
        (
            "{\"a\":1 2}",
            "Expected ',' or '}' after property value in JSON at position 7 (line 1 column 8)",
        ),
        (
            "{\"a\":1}}",
            "Unexpected non-whitespace character after JSON at position 7 (line 1 column 8)",
        ),
        (
            "{\"a\":1,}",
            "Expected double-quoted property name in JSON at position 7 (line 1 column 8)",
        ),
        (
            "{\"a\":1,",
            "Expected double-quoted property name in JSON at position 7 (line 1 column 8)",
        ),
        (
            "{\"a\":1,\"b\"}",
            "Expected ':' after property name in JSON at position 10 (line 1 column 11)",
        ),
        ("[", "Unexpected end of JSON input"),
        (
            "[1",
            "Expected ',' or ']' after array element in JSON at position 2 (line 1 column 3)",
        ),
        ("[1,", "Unexpected end of JSON input"),
        ("[1,}", "Unexpected token '}', \"[1,}\" is not valid JSON"),
        ("[,]", "Unexpected token ',', \"[,]\" is not valid JSON"),
        (
            "[1 2]",
            "Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)",
        ),
        (
            "{\"a",
            "Unterminated string in JSON at position 3 (line 1 column 4)",
        ),
        (
            "\"a\\q\"",
            "Bad escaped character in JSON at position 3 (line 1 column 4)",
        ),
        (
            "1.",
            "Unterminated fractional number in JSON at position 2 (line 1 column 3)",
        ),
        (
            "1e",
            "Exponent part is missing a number in JSON at position 2 (line 1 column 3)",
        ),
        (
            "{\"a\":-",
            "No number after minus sign in JSON at position 6 (line 1 column 7)",
        ),
        (
            "01",
            "Unexpected number in JSON at position 1 (line 1 column 2)",
        ),
        ("tru", "Unexpected end of JSON input"),
        (
            "truex",
            "Unexpected non-whitespace character after JSON at position 4 (line 1 column 5)",
        ),
        ("[]", ""),
        (
            "{\n\"a\":1\n2}",
            "Expected ',' or '}' after property value in JSON at position 8 (line 3 column 1)",
        ),
        (
            "@12345678901234567890",
            "Unexpected token '@', \"@123456789\"... is not valid JSON",
        ),
        (
            "  @12345678901234567890",
            "Unexpected token '@', \"  @123456789\"... is not valid JSON",
        ),
        (
            "{\"aaaaaaaaaaaaaaaaaaaa\":@}",
            "Unexpected token '@', ...\"aaaaaaaa\":@}\" is not valid JSON",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(v8_json_error(input), *expected, "v8 message for {input:?}");
    }
}

#[test]
fn body_schema_issues_match_the_original() {
    let oversized = "a".repeat(14_680_065);
    let oversized_body =
        format!(r#"{{"message":"x","files":[{{"data":"{oversized}","mediaType":"text/plain"}}]}}"#);
    let chunk = "a".repeat(9_816_710);
    let refine_body = format!(
        r#"{{"message":"x","files":[{{"data":"{chunk}","mediaType":"text/plain"}},{{"data":"{chunk}","mediaType":"text/plain"}},{{"data":"{chunk}","mediaType":"text/plain"}}]}}"#
    );
    let too_many = format!(
        r#"{{"message":"x","files":[{}]}}"#,
        vec![r#"{"data":"a","mediaType":"text/plain"}"#; 21].join(",")
    );
    type BodyCase<'a> = (&'a str, Option<Vec<(&'a str, &'a str)>>);
    let cases: Vec<BodyCase> = vec![
        ("{\"message\":\"x\"}", None),
        (
            "{}",
            Some(vec![(
                "message",
                "Invalid input: expected string, received undefined",
            )]),
        ),
        (
            "{\"message\":5}",
            Some(vec![(
                "message",
                "Invalid input: expected string, received number",
            )]),
        ),
        (
            "\"x\"",
            Some(vec![(
                "root",
                "Invalid input: expected object, received string",
            )]),
        ),
        (
            "null",
            Some(vec![(
                "root",
                "Invalid input: expected object, received null",
            )]),
        ),
        (
            "5",
            Some(vec![(
                "root",
                "Invalid input: expected object, received number",
            )]),
        ),
        (
            "[]",
            Some(vec![(
                "root",
                "Invalid input: expected object, received array",
            )]),
        ),
        (
            "true",
            Some(vec![(
                "root",
                "Invalid input: expected object, received boolean",
            )]),
        ),
        (
            "{\"message\":\"x\",\"requestContext\":5}",
            Some(vec![(
                "requestContext",
                "Invalid input: expected record, received number",
            )]),
        ),
        (
            "{\"message\":\"x\",\"requestContext\":[]}",
            Some(vec![(
                "requestContext",
                "Invalid input: expected record, received array",
            )]),
        ),
        (
            "{\"message\":\"x\",\"files\":\"f\"}",
            Some(vec![(
                "files",
                "Invalid input: expected array, received string",
            )]),
        ),
        ("{\"message\":\"x\",\"files\":[]}", None),
        (
            "{\"message\":\"x\",\"files\":[{\"mediaType\":\"text/plain\"}]}",
            Some(vec![(
                "files.0.data",
                "Invalid input: expected string, received undefined",
            )]),
        ),
        (
            "{\"message\":\"x\",\"files\":[{\"data\":5,\"mediaType\":\"text/plain\"}]}",
            Some(vec![(
                "files.0.data",
                "Invalid input: expected string, received number",
            )]),
        ),
        (
            "{\"message\":\"x\",\"files\":[{\"data\":\"a\"}]}",
            Some(vec![(
                "files.0.mediaType",
                "Invalid input: expected string, received undefined",
            )]),
        ),
        (
            "{\"message\":\"x\",\"files\":[{\"data\":\"a\",\"mediaType\":5}]}",
            Some(vec![(
                "files.0.mediaType",
                "Invalid input: expected string, received number",
            )]),
        ),
        (
            "{\"message\":\"x\",\"files\":[5]}",
            Some(vec![(
                "files.0",
                "Invalid input: expected object, received number",
            )]),
        ),
        (
            "{\"message\":\"x\",\"files\":[{}]}",
            Some(vec![
                (
                    "files.0.data",
                    "Invalid input: expected string, received undefined",
                ),
                (
                    "files.0.mediaType",
                    "Invalid input: expected string, received undefined",
                ),
            ]),
        ),
        (
            &oversized_body,
            Some(vec![(
                "files.0.data",
                "Too big: expected string to have <=14680064 characters",
            )]),
        ),
        (
            &refine_body,
            Some(vec![("files", "Total attachment size exceeds limit")]),
        ),
        (
            &too_many,
            Some(vec![(
                "files",
                "Too big: expected array to have <=20 items",
            )]),
        ),
        (
            "{\"message\":5,\"requestContext\":[],\"files\":\"f\"}",
            Some(vec![
                ("message", "Invalid input: expected string, received number"),
                (
                    "requestContext",
                    "Invalid input: expected record, received array",
                ),
                ("files", "Invalid input: expected array, received string"),
            ]),
        ),
        (
            "{\"message\":\"x\",\"files\":[{\"data\":\"a\",\"mediaType\":\"text/plain\",\"filename\":\"f.txt\",\"extra\":1}]}",
            None,
        ),
    ];
    for (body, expected) in &cases {
        let parsed = match gate_body(Some(body.as_bytes()), &json_headers()) {
            BodyGate::Value(value) => Body::Value(value),
            _ => panic!("expected parsed body for {body:?}"),
        };
        let observed: Vec<(String, String)> =
            schema_issues(&parsed).map_or_else(Vec::new, |issues| {
                issues
                    .iter()
                    .map(|issue| {
                        (
                            issue["field"].as_str().unwrap_or_default().to_owned(),
                            issue["message"].as_str().unwrap_or_default().to_owned(),
                        )
                    })
                    .collect()
            });
        let expected: Vec<(String, String)> = expected.as_ref().map_or_else(Vec::new, |issues| {
            issues
                .iter()
                .map(|(field, message)| ((*field).to_owned(), (*message).to_owned()))
                .collect()
        });
        assert_eq!(observed, expected, "issues for {body:?}");
    }
}
#[derive(serde::Deserialize)]
struct ReplayReceipt {
    name: String,
    path: String,
    body: Option<String>,
    #[serde(rename = "contentType")]
    content_type: Option<bool>,
    origin: Option<bool>,
    live: Option<String>,
    status: u16,
    response: Value,
}

#[derive(serde::Deserialize)]
struct Receipts {
    requests: Vec<ReplayReceipt>,
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL oracle and its exact receipts"]
async fn replay_captured_steer_receipts() {
    use sqlx::postgres::PgPoolOptions;

    assert_eq!(
        std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    assert_eq!(
        std::env::var("DATABASE_URL").ok().as_deref(),
        Some(db_url().as_str())
    );
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&db_url())
        .await
        .expect("connect to disposable database");
    sqlx::query(
            r#"INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
            VALUES ('steer-cold-thread','local','Cold steer synthetic','{}',now(),now()),
                   ('steer-foreign-thread','steer-foreign-res','Foreign steer synthetic','{}',now(),now())
            ON CONFLICT (id) DO NOTHING"#,
        )
        .execute(&pool)
        .await
        .expect("seed steer threads");
    let receipts: Receipts =
        serde_json::from_str(include_str!("factory-controller-steer-original.json"))
            .expect("valid capture receipts");
    assert!(!receipts.requests.is_empty());
    for case in &receipts.requests {
        let segments: Vec<&str> = case.path.split('/').collect();
        let [
            _,
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            action,
        ] = segments.as_slice()
        else {
            panic!("unexpected captured path {}", case.path);
        };
        let follow_up = *action == "follow-up";
        let mut headers = HeaderMap::new();
        if case.content_type.unwrap_or(false) {
            headers.insert(
                header::CONTENT_TYPE,
                "application/json".parse().expect("header"),
            );
        }
        if case.origin.unwrap_or(false) {
            headers.insert(
                header::ORIGIN,
                "http://127.0.0.1:4127".parse().expect("header"),
            );
        }
        let raw_body = case.body.as_deref().map_or_else(
            || Some(Vec::new()),
            |body| {
                let bytes = body.as_bytes();
                (bytes.len() <= BODY_LIMIT).then(|| bytes.to_vec())
            },
        );
        let response = super::handle(
            &pool,
            &["github"],
            super::SteerRequest {
                controller_id: controller,
                session_id: session,
                follow_up,
                live_resource: case.live.as_deref(),
                raw_body,
                headers: &headers,
            },
        )
        .await;
        assert_eq!(response.status(), case.status, "{}", case.name);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        let observed: Value = serde_json::from_slice(&bytes).expect("json response body");
        assert_eq!(observed, case.response, "{}", case.name);
    }
    println!(
        "Matched {} captured steer receipts",
        receipts.requests.len()
    );
}
