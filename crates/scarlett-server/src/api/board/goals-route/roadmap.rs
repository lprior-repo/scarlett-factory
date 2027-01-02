use axum::{Extension,body::to_bytes,extract::{Path,Request,rejection::PathRejection},http::{Method,StatusCode},response::Response};
use scarlett_core::goals::roadmap::{RoadmapCommand,RoadmapReport};
use scarlett_runtime::goals::roadmap::{RoadmapError,Scope,review};
use serde_json::json;
use super::{ProjectReads,goals_file,missing,native_json};
use super::super::contract::{PrincipalKind,authorize_request};

pub(in super::super) async fn handle(Extension(storage): Extension<ProjectReads>, path: Result<Path<String>,PathRejection>, request: Request) -> Response {
    let headers=request.headers().clone();
    let error=|status,message:&str| native_json(status,json!({"error":message,"message":message}),&headers);
    let Ok(Path(id))=path else { return missing(&headers) };
    let (principal,scope)=match authorize_request(&storage.pool,&request).await {
        Ok(pair)=>pair,
        Err(e)=>return error(e.status(),"Project authorization failed"),
    };
    let project=scope.project_id().to_string();
    if !project.eq_ignore_ascii_case(&id) { return missing(&headers); }
    let human=matches!(principal.kind(),PrincipalKind::Local | PrincipalKind::Session { .. });
    let write=request.method()==Method::POST;
    let Some(file)=goals_file() else {
        return if write { error(StatusCode::CONFLICT,"Configure project goals before proposing work.") }
            else { native_json(StatusCode::OK,json!(RoadmapReport::default()),&headers) };
    };
    let command=if write {
        let Ok(bytes)=to_bytes(request.into_body(),16384).await else { return error(StatusCode::BAD_REQUEST,"Roadmap command exceeds 16 KiB") };
        let Ok(input)=serde_json::from_slice::<RoadmapCommand>(&bytes) else { return error(StatusCode::BAD_REQUEST,"Invalid roadmap command") };
        Some(input)
    } else { None };
    let identity=Scope { org:scope.org_id(),project:&project,actor:principal.user_id(),human };
    match review(&storage.pool,&file,identity,command).await {
        Ok(report)=>native_json(StatusCode::OK,json!(report),&headers),
        Err(e)=>{
            let status=match &e {
                RoadmapError::Forbidden=>StatusCode::FORBIDDEN,
                RoadmapError::Stale|RoadmapError::Capacity=>StatusCode::CONFLICT,
                RoadmapError::Invalid=>StatusCode::UNPROCESSABLE_ENTITY,
                _=>StatusCode::INTERNAL_SERVER_ERROR,
            };
            error(status,&e.to_string())
        }
    }
}
