use super::{
    Extension, Path, ProjectReads, Request, Response, StatusCode, Value, json, native_json,
    not_found,
};
use crate::units::{
    stored_agents as agents, contract::agent_api::stored_scope::StoredScope,
};

pub(in crate::units) async fn get_agent_skill(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, skill_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = super::route_gate_failure(&request) {
        return response;
    }
    let scope = match StoredScope::require(request.extensions(), request.headers()) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let identifier = crate::units::query_pairs(&request)
        .and_then(|pairs| {
            pairs
                .into_iter()
                .find_map(|(key, value)| (key == "path").then(|| value.into_owned()))
        })
        .unwrap_or(skill_name);
    let headers = request.headers();
    let failed = || {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"}),
            headers,
        )
    };
    let registry = super::registry();
    let stored;
    let (workspace, assignments) = if registry["agents"].get(&agent_id).is_some() {
        let assignments = registry["agentSkills"].get(&agent_id).cloned();
        if let Some(skills) = assignments.as_ref().and_then(Value::as_object)
            && let Some(skill) = skills
                .get(&identifier)
                .or_else(|| skills.values().find(|s| s["path"] == identifier))
        {
            return native_json(StatusCode::OK, skill.clone(), headers);
        }
        (
            &registry["agentDetails"][&agent_id]["workspace"],
            assignments,
        )
    } else {
        stored = match agents::published_agent_in(&storage.pool, Some(&scope), &agent_id).await {
            Ok(Some(agent)) => agent,
            Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
            Err(_) => return failed(),
        };
        let assignments = stored.get("skills").cloned();
        if let Some(assignments) = assignments
            .as_ref()
            .filter(|value| value.as_object().is_some_and(|map| !map.is_empty()))
        {
            let name = identifier.strip_suffix("/SKILL.md").map_or(identifier.as_str(), |name| name);
            match versioned(&storage.pool, &scope, assignments, Some(name)).await {
                Ok(skills) if !skills.is_empty() => {
                    if let Some(skill) = skills.into_iter().next() {
                        return native_json(StatusCode::OK, skill, headers);
                    }
                }
                Ok(_) => {}
                Err(_) => return failed(),
            }
        }
        (&stored["workspace"], assignments)
    };
    #[cfg(target_os = "linux")]
    if workspace["type"] == "id"
        && let Some(id) = workspace["workspaceId"].as_str()
    {
        use crate::units::workspaces::{registrations, workspace_skills};
        let Ok(auth) = super::resolve_request_auth(&request) else {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            );
        };
        let key = identifier.clone();
        match registrations::read_scoped(&storage, &auth, &scope, id, move |checkout| {
            workspace_skills::assigned_detail(checkout, &key, assignments.as_ref())
        })
        .await
        {
            Ok(Some(Ok(Some(detail)))) => return native_json(StatusCode::OK, detail, headers),
            Ok(Some(Err(_))) => return failed(),
            Err(error) => return registrations::unavailable(headers, error),
            Ok(None | Some(Ok(None))) => {}
        }
    }
    not_found(format!("Skill \"{identifier}\" not found"), &request)
}

pub(in crate::units) async fn versioned(
    pool: &sqlx::PgPool,
    scope: &StoredScope,
    assignments: &Value,
    name: Option<&str>,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar::<_, Value>(
        r#"
        SELECT jsonb_strip_nulls(jsonb_build_object(
            'name', v.name, 'path', v.name,
            'source', jsonb_build_object('type','local','projectPath',v.name),
            'description', coalesce(a.config->>'description',v.description),
            'instructions', coalesce(a.config->>'instructions',v.instructions),
            'license', v.license, 'compatibility', v.compatibility, 'metadata', v.metadata,
            'references', coalesce(v."references",'[]'::jsonb),
            'scripts', coalesce(v.scripts,'[]'::jsonb), 'assets', coalesce(v.assets,'[]'::jsonb)))
        FROM jsonb_each($1::jsonb) AS a(id,config)
        JOIN scarlett_skills s ON s.id=a.id AND s.org_id=$4 AND s.project_id=$5::uuid
        JOIN scarlett_skill_versions v ON v.org_id=s.org_id AND v.project_id=s.project_id
            AND v."skillId"=s.id AND v.id=coalesce(
            nullif(a.config->>'pin',''),
            CASE WHEN a.config->>'strategy'='latest' THEN coalesce(s."activeVersionId",
                (SELECT newest.id FROM scarlett_skill_versions newest WHERE newest.org_id=s.org_id
                    AND newest.project_id=s.project_id AND newest."skillId"=s.id
                 ORDER BY newest."versionNumber" DESC LIMIT 1)) END)
        WHERE ($2::text IS NULL OR v.name=$2) AND v.tree->'entries' ? 'SKILL.md'
            AND (s."authorId" IS NULL OR s."authorId"=$3 OR s.visibility='public')
            AND s.status='published'
        ORDER BY v.name,s.id LIMIT $6"#,
    )
    .bind(assignments)
    .bind(name)
    .bind(scope.user_id())
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(if name.is_some() { 1_i64 } else { 64_i64 })
    .fetch_all(pool)
    .await
}
