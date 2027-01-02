use axum::{Extension,extract::{Path,Request,rejection::PathRejection},http::Method,response::Response};
use scarlett_runtime::pg::cost_nodes::{self,report};
use serde_json::{Value,json};
use super::{ProjectReads,authorize,body,database,idempotency_key,invalid_budget,invalid_query,lock_owned_project,
    map_cost_error,mutation_response,project_path,replay,request_hash,save_response};

pub(in crate::units) async fn budget_center(
    Extension(storage): Extension<ProjectReads>,path:Result<Path<String>,PathRejection>,request:Request,
) -> Response {
    let headers=request.headers().clone();
    let result = async {
        let project=project_path(path)?;
        let scope=authorize(&storage,&request,project).await?;
        if request.method()==Method::GET {
            let mut tx=storage.pool.begin().await.map_err(|_| database())?;
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await.map_err(|_| database())?;
            let owner:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM projects WHERE org_id=$1 AND id=$2 AND created_by=$3)")
                .bind(&scope.org).bind(project).bind(&scope.actor).fetch_one(&mut *tx).await.map_err(|_| database())?;
            let view=match (owner,request.uri().query()) {
                (false,_)=>json!({"canManage":false,"alerts":[]}),
                (true,Some("alerts"))=>json!({"alerts":report::alerts(&mut tx,&scope.org,project,&scope.actor).await.map_err(map_cost_error)?}),
                (true,None)=>{
                    let mut data=report::overview(&mut tx,&scope.org,project,&scope.actor,jiff::Timestamp::now()).await.map_err(map_cost_error)?;
                    data["canManage"]=Value::Bool(true);
                    data
                }
                _=>return Err(invalid_query()),
            };
            tx.commit().await.map_err(|_| database())?;
            return Ok(view);
        }
        let path=request.uri().path().to_owned();
        let (headers,bytes,input)=body(request).await?;
        let key=idempotency_key(&headers)?;
        let hash=request_hash(&Method::POST,&path,&bytes);
        let mut tx=storage.pool.begin().await.map_err(|_| database())?;
        lock_owned_project(&mut tx,&scope).await.map_err(map_cost_error)?;
        let operation="budget.center";
        if let Some(saved)=replay(&mut tx,&scope,operation,&key,&hash).await.map_err(map_cost_error)? {
            tx.commit().await.map_err(|_| database())?;
            return Ok(saved);
        }
        let id=if input.contains_key("category") {
            let charge=serde_json::from_value(Value::Object(input)).map_err(|_| invalid_budget())?;
            cost_nodes::record_charge(&mut tx,&scope.org,project,&scope.actor,charge).await
        } else {
            let daily=serde_json::from_value(Value::Object(input)).map_err(|_| invalid_budget())?;
            cost_nodes::set_limit(&mut tx,&scope.org,project,&scope.actor,daily).await
        }.map_err(map_cost_error)?;
        let response=json!({"id":id});
        save_response(&mut tx,&scope,operation,&key,&hash,&response).await.map_err(map_cost_error)?;
        tx.commit().await.map_err(|_| database())?;
        Ok(response)
    }.await;
    mutation_response(result,&headers)
}
