use super::*;
use axum::body::to_bytes;
use scarlett_runtime::flow::store::types::StepKey;
use serde::Deserialize;

const MAX_VALUE_BYTES: usize = 4096;
const MAX_BODY_BYTES: usize = 6 * MAX_VALUE_BYTES + 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    execution: i32,
    firing: i64,
    attempt: i32,
    value: String,
}

fn answer_scope(request: &Request, project: String, run: &str) -> Result<Scope, Response> {
    super::require_project_scope(request, &project)?;
    let headers = request.headers();
    let auth = request_auth::resolve_request_auth(request)
        .map_err(|_| failure(StatusCode::UNAUTHORIZED, "unauthorized", headers))?;
    if project.is_empty() || project.len() > 128 || project.contains('\0') {
        return Err(failure(StatusCode::BAD_REQUEST, "Invalid project", headers));
    }
    if request.uri().query().is_some() {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "Unexpected query",
            headers,
        ));
    }
    let run = Uuid::parse_str(run)
        .map_err(|_| failure(StatusCode::BAD_REQUEST, "Invalid run UUID", headers))?;
    Ok(Scope {
        org: auth.org_id,
        project,
        run,
        execution: None,
    })
}

fn parse_answer(body: &[u8]) -> Option<Answer> {
    let Ok(answer) = serde_json::from_slice::<Answer>(body) else {
        return None;
    };
    (answer.execution >= 0
        && u32::try_from(answer.firing).is_ok()
        && answer.attempt >= 0
        && answer.value.len() <= MAX_VALUE_BYTES
        && !answer.value.trim().is_empty())
    .then_some(answer)
}

async fn enqueue(pool: &PgPool, scope: &Scope, answer: Answer) -> Result<bool, sqlx::Error> {
    authorize(pool, scope).await?;
    let key = StepKey {
        run_id: scope.run,
        execution: answer.execution,
        firing: answer.firing,
        attempt: answer.attempt,
    };
    owner::answer_execution(pool, &scope.project, key, Value::String(answer.value)).await
}

pub(in super::super) async fn answer(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match answer_scope(&request, project, &run) {
        Ok(scope) => scope,
        Err(response) => return private(response),
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let answer = match tokio::time::timeout(READ_TIMEOUT, to_bytes(body, MAX_BODY_BYTES)).await {
        Ok(Ok(bytes)) => parse_answer(&bytes),
        _ => None,
    };
    let Some(answer) = answer else {
        return private(failure(
            StatusCode::BAD_REQUEST,
            "Invalid answer body",
            headers,
        ));
    };
    let response =
        match tokio::time::timeout(READ_TIMEOUT, enqueue(&storage.pool, &scope, answer)).await {
            Ok(Ok(true)) => native_json(StatusCode::ACCEPTED, json!({"queued": true}), headers),
            Ok(Ok(false)) => failure(
                StatusCode::CONFLICT,
                "Question is not answerable. Refresh the run and retry if this question appears.",
                headers,
            ),
            Ok(Err(error)) => read_error(error, headers),
            Err(_) => failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Flow answer timed out",
                headers,
            ),
        };
    private(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_value(value: &str) -> Option<Answer> {
        let body = json!({"execution": 0, "firing": 3, "attempt": 1, "value": value});
        parse_answer(body.to_string().as_bytes())
    }

    #[test]
    fn answer_limit_counts_utf8_bytes_before_trimming() {
        let exact = "é".repeat(2048);
        assert_eq!(
            parse_value(&exact).map(|answer| answer.value),
            Some(exact.to_owned())
        );
        assert!(parse_value(&format!("{exact} ")).is_none());
    }

    #[test]
    fn answer_rejects_blank_values_but_preserves_surrounding_whitespace() {
        for blank in ["", " \t\n", "\u{2003}"] {
            assert!(parse_value(blank).is_none());
        }
        let value = "  yes\n";
        assert_eq!(
            parse_value(value).map(|answer| answer.value).as_deref(),
            Some(value)
        );
    }

    #[test]
    fn answer_requires_exact_fields_and_types() {
        for body in [
            r#"{"execution":0,"firing":3,"attempt":1,"value":"yes","extra":true}"#,
            r#"{"execution":0,"firing":3,"value":"yes"}"#,
            r#"{"execution":0,"firing":3,"attempt":1,"value":true}"#,
            r#"{"execution":0,"firing":"3","attempt":1,"value":"yes"}"#,
            r#"{"execution":0,"firing":3,"attempt":1,"value":"yes","value":"no"}"#,
        ] {
            assert!(parse_answer(body.as_bytes()).is_none(), "{body}");
        }
    }

    #[test]
    fn answer_rejects_out_of_range_step_keys() {
        for (execution, firing, attempt) in [
            (-1_i64, 0_i64, 0_i64),
            (0, -1, 0),
            (0, 0, -1),
            (2147483648, 0, 0),
            (0, 4294967296, 0),
            (0, 0, 2147483648),
        ] {
            let body = json!({
                "execution": execution, "firing": firing, "attempt": attempt, "value": "yes"
            });
            assert!(
                parse_answer(body.to_string().as_bytes()).is_none(),
                "{body}"
            );
        }
    }
}
