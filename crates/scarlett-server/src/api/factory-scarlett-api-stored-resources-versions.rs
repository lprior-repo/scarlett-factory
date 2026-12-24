use super::*;
#[allow(clippy::too_many_arguments)]
pub(super) async fn versions(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    tail: &[&str],
    method: Method,
    request: Request,
    headers: &axum::http::HeaderMap,
    prompt_scope: Option<&str>,
    scorer_org: Option<&str>,
) -> Response {
    if tail.is_empty() && method == Method::GET {
        let query = request.uri().query();
        let (page, per_page) =
            match super::super::factory_scarlett_api_stored_extra::parse_page_params(query, 20) {
                Ok((page, per_page)) if per_page <= 100 => (page, per_page),
                _ => return invalid_page_params(headers),
            };
        let (order_by, direction) = match version_order(query) {
            Ok(order) => order,
            Err(()) => return invalid_page_params(headers),
        };
        let Some(offset) = page
            .checked_mul(per_page)
            .and_then(|offset| i64::try_from(offset).ok())
        else {
            return invalid_page_params(headers);
        };
        let parent_sql = match kind {
            Kind::Prompt => format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE id=$1 AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)))",
                kind.table()
            ),
            Kind::Scorer => format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE id=$1 AND \"organizationId\"=$2)",
                kind.table()
            ),
        };
        let exists = match kind {
            Kind::Prompt => {
                sqlx::query_scalar::<_, bool>(&parent_sql)
                    .bind(id)
                    .bind(prompt_scope)
                    .bind(SCOPE_KEY)
                    .fetch_one(pool)
                    .await
            }
            Kind::Scorer => {
                sqlx::query_scalar::<_, bool>(&parent_sql)
                    .bind(id)
                    .bind(scorer_org)
                    .fetch_one(pool)
                    .await
            }
        };
        let exists = match exists {
            Ok(exists) => exists,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        if !exists {
            return error(
                StatusCode::NOT_FOUND,
                format!("{} with id {id} not found", kind.noun()),
                headers,
            );
        }
        let total = match count_versions(pool, kind, id, prompt_scope).await {
            Ok(total) => usize::try_from(total).unwrap_or(usize::MAX),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let per_page_i64 = match i64::try_from(per_page) {
            Ok(per_page) => per_page,
            Err(_) => return invalid_page_params(headers),
        };
        let versions = match list_versions(
            pool,
            kind,
            id,
            prompt_scope,
            per_page_i64,
            offset,
            order_by,
            direction,
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let has_more = offset.saturating_add(i64::try_from(versions.len()).unwrap_or(i64::MAX))
            < i64::try_from(total).unwrap_or(i64::MAX);
        let mut payload = page_metadata(total, page, per_page, has_more);
        payload["versions"] = json!(versions);
        return native_json(StatusCode::OK, payload, headers);
    }
    if tail.is_empty() && method == Method::POST {
        let body = match read_body(request, headers).await {
            Ok(body) if valid_change_message(&body) => body,
            Ok(_) => return invalid_body(headers),
            Err(response) => return response,
        };
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let parent_sql = match kind {
            Kind::Prompt => format!(
                "SELECT id FROM {} WHERE id=$1 AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)) FOR UPDATE",
                kind.table()
            ),
            Kind::Scorer => format!(
                "SELECT id FROM {} WHERE id=$1 AND \"organizationId\"=$2 FOR UPDATE",
                kind.table()
            ),
        };
        let locked = match kind {
            Kind::Prompt => {
                sqlx::query(&parent_sql)
                    .bind(id)
                    .bind(prompt_scope)
                    .bind(SCOPE_KEY)
                    .fetch_optional(&mut *tx)
                    .await
            }
            Kind::Scorer => {
                sqlx::query(&parent_sql)
                    .bind(id)
                    .bind(scorer_org)
                    .fetch_optional(&mut *tx)
                    .await
            }
        };
        match locked {
            Ok(Some(_)) => (),
            Ok(None) => {
                return if prompt_scope.is_some() {
                    prompt_not_found(headers)
                } else {
                    error(
                        StatusCode::NOT_FOUND,
                        format!("{} with id {id} not found", kind.noun()),
                        headers,
                    )
                };
            }
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        }
        let resolved_sql = format!(
            "{} WHERE p.id=$1 AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text))",
            resolved_select(kind, matches!(kind, Kind::Prompt))
        );
        let parent = match sqlx::query(&resolved_sql)
            .bind(id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(row)) => match resolved_row(kind, row) {
                Ok(value) => value,
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            },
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
        let config = config_from_version(kind, &parent);
        let previous_sql = format!(
            "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC LIMIT 1",
            kind.versions(),
            kind.parent_column(),
            kind.table(),
            kind.parent_column()
        );
        let previous = match sqlx::query(&previous_sql)
            .bind(id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(row) => row.map(|row| response_config(kind, &row.get("version"))),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let fields = changed_fields(kind, previous.as_ref(), &config);
        let version = match create_version_in(
            &mut tx,
            kind,
            id,
            &config,
            body.get("changeMessage").and_then(Value::as_str),
            Value::Array(fields),
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        return match tx.commit().await {
            Ok(()) => native_json(StatusCode::OK, version, headers),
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
                    json!({
                        "field": field,
                        "message": "Invalid input: expected string, received undefined"
                    })
                })
                .collect::<Vec<_>>();
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":issues}),
                headers,
            );
        }
        let (from, to) = (from.unwrap_or_default(), to.unwrap_or_default());
        let (mut from, mut to) = match (
            get_version(pool, kind, id, &from, prompt_scope).await,
            get_version(pool, kind, id, &to, prompt_scope).await,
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
        normalize_date_time(&mut from, "createdAt", "createdAtZ");
        normalize_date_time(&mut to, "createdAt", "createdAtZ");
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
    let mut version = match get_version(pool, kind, id, &version_id, prompt_scope).await {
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
    normalize_date_time(&mut version, "createdAt", "createdAtZ");
    if tail.len() == 2 && method == Method::GET {
        return native_json(StatusCode::OK, version, headers);
    }
    if tail.len() == 3 && tail[2] == "activate" && method == Method::POST {
        let sql = format!(
            "UPDATE {} SET \"activeVersionId\"=$2,status='published',\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1 AND ($3::text IS NULL OR (metadata -> $4::text = to_jsonb($3::text) AND EXISTS (SELECT 1 FROM {} WHERE id=$2 AND \"{}\"=$1)))",
            kind.table(),
            kind.versions(),
            kind.parent_column()
        );
        return match sqlx::query(&sql)
            .bind(id)
            .bind(&version_id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .execute(pool)
            .await
        {
            Ok(result) if prompt_scope.is_some() && result.rows_affected() == 0 => {
                prompt_not_found(headers)
            }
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
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let parent_sql = match kind {
            Kind::Prompt => format!(
                "SELECT id FROM {} WHERE id=$1 AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)) FOR UPDATE",
                kind.table()
            ),
            Kind::Scorer => format!(
                "SELECT id FROM {} WHERE id=$1 AND \"organizationId\"=$2 FOR UPDATE",
                kind.table()
            ),
        };
        let locked = match kind {
            Kind::Prompt => {
                sqlx::query(&parent_sql)
                    .bind(id)
                    .bind(prompt_scope)
                    .bind(SCOPE_KEY)
                    .fetch_optional(&mut *tx)
                    .await
            }
            Kind::Scorer => {
                sqlx::query(&parent_sql)
                    .bind(id)
                    .bind(scorer_org)
                    .fetch_optional(&mut *tx)
                    .await
            }
        };
        match locked {
            Ok(Some(_)) => (),
            Ok(None) => {
                return if prompt_scope.is_some() {
                    prompt_not_found(headers)
                } else {
                    error(
                        StatusCode::NOT_FOUND,
                        format!("{} with id {id} not found", kind.noun()),
                        headers,
                    )
                };
            }
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        }
        let latest_sql = format!(
            "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC LIMIT 1",
            kind.versions(),
            kind.parent_column(),
            kind.table(),
            kind.parent_column()
        );
        let latest = match sqlx::query(&latest_sql)
            .bind(id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(row) => row.map(|row| response_config(kind, &row.get("version"))),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let current = config_from_version(kind, &version);
        let fields = changed_fields(kind, latest.as_ref(), &current);
        let number = version
            .get("versionNumber")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        let restored = match create_version_in(
            &mut tx,
            kind,
            id,
            &current,
            Some(&format!("Restored from version {number}")),
            Value::Array(fields),
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        return match tx.commit().await {
            Ok(()) => native_json(StatusCode::OK, restored, headers),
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
        let sql = format!(
            "DELETE FROM {} WHERE id=$1 AND \"{}\"=$2 AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM {} WHERE id=$2 AND metadata -> $4::text = to_jsonb($3::text) AND \"activeVersionId\" IS DISTINCT FROM $1 FOR UPDATE))",
            kind.versions(),
            kind.parent_column(),
            kind.table()
        );
        return match sqlx::query(&sql)
            .bind(&version_id)
            .bind(id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .execute(pool)
            .await
        {
            Ok(result) if prompt_scope.is_some() && result.rows_affected() == 0 => error(
                StatusCode::CONFLICT,
                "Prompt block version changed during deletion",
                headers,
            ),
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
