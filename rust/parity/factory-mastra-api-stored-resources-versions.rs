use super::*;
pub(super) async fn versions(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    tail: &[&str],
    method: Method,
    request: Request,
    headers: &axum::http::HeaderMap,
    prompt_scope: Option<&str>,
) -> Response {
    if tail.is_empty() && method == Method::GET {
        let versions = match list_versions(pool, kind, id, prompt_scope).await {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let total = versions.len();
        return native_json(
            StatusCode::OK,
            json!({"versions":versions,"total":total,"page":0,"perPage":20,"hasMore":false}),
            headers,
        );
    }
    if tail.is_empty() && method == Method::POST {
        let body = match read_body(request, headers).await {
            Ok(body) => body,
            Err(response) => return response,
        };
        let parent = match get_resolved(pool, kind, id, "draft", prompt_scope).await {
            Ok(Some(value)) => value,
            Ok(None) => {
                return error(
                    StatusCode::NOT_FOUND,
                    format!("{} with id {id} not found", kind.noun()),
                    headers,
                );
            }
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let active = parent.get("activeVersionId").and_then(Value::as_str);
        let current = if let Some(active_id) = active {
            match get_version(pool, kind, id, active_id, prompt_scope).await {
                Ok(value) => value,
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            }
        } else {
            match latest_version(pool, kind, id, prompt_scope).await {
                Ok(value) => value,
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            }
        };
        let Some(current) = current else {
            return error(
                StatusCode::NOT_FOUND,
                format!("{} with id {id} not found", kind.noun()),
                headers,
            );
        };
        let previous = match latest_version(pool, kind, id, prompt_scope).await {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let config = config_from_version(kind, &current);
        let fields = kind
            .fields()
            .iter()
            .filter(|field| {
                previous.as_ref().and_then(|version| version.get(**field)) != config.get(**field)
            })
            .map(|field| json!(field))
            .collect::<Vec<_>>();
        return match create_version(
            pool,
            kind,
            id,
            &config,
            body.get("changeMessage").and_then(Value::as_str),
            Value::Array(fields),
            prompt_scope,
        )
        .await
        {
            Ok(value) => native_json(StatusCode::OK, value, headers),
            Err(sqlx::Error::RowNotFound) if prompt_scope.is_some() => prompt_not_found(headers),
            Err(_) => error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if tail.len() == 2 && tail[1] == "compare" && method == Method::GET {
        let query = request.uri().query().map(str::to_owned);
        let from = query_param(query.as_deref(), "from");
        let to = query_param(query.as_deref(), "to");
        if from.is_none() || to.is_none() {
            let issues = [("from", from), ("to", to)]
                .into_iter()
                .filter(|(_, value)| value.is_none())
                .map(|(field, _)| {
                    json!({"field":field,"message":"Invalid input: expected string, received undefined"})
                })
                .collect::<Vec<_>>();
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":issues}),
                headers,
            );
        }
        let (from, to) = (from.unwrap_or_default(), to.unwrap_or_default());
        let (from, to) = match (
            get_version(pool, kind, id, from, prompt_scope).await,
            get_version(pool, kind, id, to, prompt_scope).await,
        ) {
            (Ok(Some(from)), Ok(Some(to))) => (from, to),
            (Ok(None), _) | (_, Ok(None)) => {
                return error(StatusCode::NOT_FOUND, "Version not found", headers);
            }
            _ => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let diffs = kind
            .fields()
            .iter()
            .filter_map(|field| {
                let previous = from.get(*field);
                let current = to.get(*field);
                (previous != current)
                    .then(|| json!({"field":field,"previousValue":previous,"currentValue":current}))
            })
            .collect::<Vec<_>>();
        return native_json(
            StatusCode::OK,
            json!({"diffs":diffs,"fromVersion":from,"toVersion":to}),
            headers,
        );
    }
    let Some(version_selector) = tail.get(1).copied() else {
        return error(StatusCode::NOT_FOUND, "Not Found", headers);
    };
    let version_id = if version_selector == "@latest" {
        match latest_version(pool, kind, id, prompt_scope).await {
            Ok(Some(version)) => version
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            Ok(None) => return error(StatusCode::NOT_FOUND, "Version not found", headers),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        }
    } else {
        version_selector.to_owned()
    };
    let version = match get_version(pool, kind, id, &version_id, prompt_scope).await {
        Ok(Some(version)) => version,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                format!("Version with id {version_id} not found"),
                headers,
            );
        }
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if tail.len() == 2 && method == Method::GET {
        return native_json(StatusCode::OK, version, headers);
    }
    if tail.len() == 3 && tail[2] == "activate" && method == Method::POST {
        let sql = format!(
            "UPDATE {} SET \"activeVersionId\"=$2,status='published',\"updatedAt\"=now() WHERE id=$1 AND ($3::text IS NULL OR (metadata -> $4::text = to_jsonb($3::text) AND EXISTS (SELECT 1 FROM {} WHERE id=$2 AND \"{}\"=$1)))",
            kind.table(), kind.versions(), kind.parent_column()
        );
        return match sqlx::query(&sql)
            .bind(id)
            .bind(&version_id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .execute(pool)
            .await
        {
            Ok(result) if prompt_scope.is_some() && result.rows_affected() == 0 => prompt_not_found(headers),
            Ok(_) => native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} is now active",version.get("versionNumber").and_then(Value::as_i64).unwrap_or_default()),"activeVersionId":version_id}),
                headers,
            ),
            Err(_) => error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if tail.len() == 3 && tail[2] == "restore" && method == Method::POST {
        let latest = match latest_version(pool, kind, id, prompt_scope).await {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let current = config_from_version(kind, &version);
        let fields = kind
            .fields()
            .iter()
            .filter(|field| {
                latest.as_ref().and_then(|value| value.get(**field)) != current.get(**field)
            })
            .map(|field| json!(field))
            .collect::<Vec<_>>();
        let number = version
            .get("versionNumber")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        return match create_version(
            pool,
            kind,
            id,
            &current,
            Some(&format!("Restored from version {number}")),
            Value::Array(fields),
            prompt_scope,
        )
        .await
        {
            Ok(value) => native_json(StatusCode::OK, value, headers),
            Err(sqlx::Error::RowNotFound) if prompt_scope.is_some() => prompt_not_found(headers),
            Err(_) => error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if tail.len() == 2 && method == Method::DELETE {
        let sql = format!(
            "SELECT 1 FROM {} WHERE id=$1 AND \"activeVersionId\"=$2 AND ($3::text IS NULL OR metadata -> $4::text = to_jsonb($3::text))",
            kind.table()
        );
        match sqlx::query(&sql)
            .bind(id)
            .bind(&version_id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .fetch_optional(pool)
            .await
        {
            Ok(Some(_)) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "Cannot delete the active version. Activate a different version first.",
                    headers,
                );
            }
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
            Ok(None) => (),
        }
        let sql = format!("DELETE FROM {} WHERE id=$1 AND \"{}\"=$2 AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM {} WHERE id=$2 AND metadata -> $4::text = to_jsonb($3::text) AND \"activeVersionId\" IS DISTINCT FROM $1 FOR UPDATE))",
            kind.versions(), kind.parent_column(), kind.table());
        return match sqlx::query(&sql)
            .bind(&version_id)
            .bind(id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .execute(pool)
            .await
        {
            Ok(result) if prompt_scope.is_some() && result.rows_affected() == 0 => {
                error(
                    StatusCode::CONFLICT,
                    "Prompt block version changed during deletion",
                    headers,
                )
            }
            Ok(_) => native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} deleted successfully",version.get("versionNumber").and_then(Value::as_i64).unwrap_or_default())}),
                headers,
            ),
            Err(_) => error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    error(StatusCode::NOT_FOUND, "Not Found", headers)
}
