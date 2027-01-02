use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::Deserialize;
use serde_json::{Value,json};
use crate::api::{self,ApiError,PROJECTS,encode};

#[derive(Deserialize)]
struct Alerts { alerts: Vec<String> }

#[component]
pub(crate) fn OwnerAlerts(project:String) -> Element {
    let mut result=use_resource(use_reactive!(|project| async move {
        api::get_project::<Alerts>(&format!("{PROJECTS}/{}/budget-center?alerts",encode(&project)),&project).await
    }));
    use_effect(move || {
        if result.state()()==UseResourceState::Ready {
            spawn(async move {
                gloo_timers::future::TimeoutFuture::new(15000).await;
                if result.finished() { result.restart(); }
            });
        }
    });
    let state=result.read();
    match &*state {
        Some(Ok(data)) if !data.alerts.is_empty()=>rsx! {
            aside { role:"alert", aria_label:"Owner alerts",
                strong { "Owner alerts · see Overview for budget decisions" }
                ul { for message in &data.alerts { li { "{message}" } } }
            }
        },
        Some(Err(_))=>rsx! { p { role:"status", "Owner alerts unavailable. Retrying shortly." } },
        _=>rsx! {},
    }
}

#[derive(Clone,Debug,Deserialize,PartialEq)]
struct Limit {
    node:String, goal_id:Option<String>,work_item_id:Option<String>,tier:String,
    revision:i64,limit_amount:i64,spent:i64,reserved:i64,
}

#[derive(Deserialize)]
struct Approval {
    id:String,goal:Option<String>,tier:String,unit:String,reason:String,spent:Option<i64>,
    extra:i64,blocked:Vec<String>,revision:i64,
}

#[derive(Deserialize)]
struct Total {
    node:String,goal_id:Option<String>,work_item_id:Option<String>,tier:String,calls:i64,
    reserved:i64,microusd:Option<i64>,unknown:i64,
}

#[derive(Deserialize)]
struct Entry {
    goal_id:Option<String>,work_item_id:Option<String>,tier:String,provider:String,model:String,
    requested_at:String,price:Option<i64>,held:bool,
}

#[derive(Deserialize)]
struct Outcome { objective_id:String,key_result_id:String,delta:Option<f64>,value:f64 }

#[derive(Default,Deserialize)]
struct Ledger { totals:Vec<Total>,events:Vec<Entry> }

#[derive(Default,Deserialize)]
#[serde(default,rename_all="camelCase")]
struct Center { can_manage:bool,owner:String,limits:Vec<Limit>,approvals:Vec<Approval>,outcomes:Vec<Outcome>,ledger:Ledger }

fn node_name(node:&str,goal:Option<&str>,item:Option<&str>)->String {
    match node {
        "owner"=>"Owner · all products".to_owned(),
        "product"=>"This product".to_owned(),
        "goal"=>format!("Goal {}",goal.unwrap_or("unassigned")),
        _=>format!("Work item {}",item.unwrap_or("unassigned")),
    }
}

fn amount(value:Option<i64>)->String {
    value.map_or_else(||"unknown".to_owned(),|n|n.to_string())
}

async fn send(project:&str,path:&str,data:&Value,key:&str)->Result<Value,ApiError> {
    let url=format!("{PROJECTS}/{}/{path}",encode(project));
    let response=Request::post(&url).header("accept","application/json").header("x-scarlett-project",project)
        .header("idempotency-key",key).json(data)?.send().await?;
    api::decode(response).await
}

#[derive(Clone)]
struct Action { path:String,data:Value }

#[component]
pub(crate) fn BudgetCenter(project:String)->Element {
    let mut data=use_resource(use_reactive!(|project| async move {
        api::get_project::<Center>(&format!("{PROJECTS}/{}/budget-center",encode(&project)),&project).await
    }));
    let mut status=use_signal(String::new);
    let mut sending=use_signal(||false);
    let mut retry=use_signal(||None::<(String,Value,String)>);
    let submit=use_callback(move |action:Action| {
        if sending() { return; }
        let prior=retry.read().as_ref().filter(|(path,data,_)| path==&action.path && data==&action.data).map(|(_,_,key)|key.clone());
        let key=match prior.map_or_else(api::automation_request_id,Ok) {
            Ok(key)=>key,Err(error)=>{ status.set(error.to_string()); return; }
        };
        sending.set(true);
        status.set("Saving…".to_owned());
        let project=project.clone();
        spawn(async move {
            match send(&project,&action.path,&action.data,&key).await {
                Ok(_)=>{ retry.set(None);status.set("Saved".to_owned()); data.restart(); }
                Err(error)=>{ retry.set(Some((action.path,action.data,key)));status.set(error.to_string()); }
            }
            sending.set(false);
        });
    });
    let loaded=data.read();
    let center=match &*loaded {
        Some(Ok(value)) if value.can_manage=>value,
        Some(Err(error))=>return rsx! { p { role:"alert", "Budget ledger unavailable: {error}" } },
        _=>return rsx! {},
    };
    rsx! {
        section { aria_label:"Owner budget ledger",
            h2 { "Budgets · {center.owner}" }
            button { r#type:"button",onclick:move |_| data.restart(),"Refresh ledger" }
            p { role:"status", "{status}" }
            for row in &center.approvals {
                article { key:"{row.id}",
                    h3 { "Needs owner · " {row.goal.as_deref().unwrap_or("product")} }
                    p { "{row.reason} · {row.tier} · spent or held " {amount(row.spent)} " · additional {row.extra} {row.unit} · blocked " {row.blocked.join(", ")} }
                    Decision { id:row.id.clone(),revision:row.revision,submit,disabled:sending() }
                }
            }
            h3 { "Daily call limits · UTC" }
            p { "Use the same node, ID and tier to change a limit. Owner limits cover all your products in this organization." }
            LimitForm { limits:center.limits.clone(),submit,disabled:sending() }
            ul { for row in &center.limits {
                li { {node_name(&row.node,row.goal_id.as_deref(),row.work_item_id.as_deref())}
                    " · {row.tier}: {row.spent} spent + {row.reserved} held / {row.limit_amount}" }
            } }
            h3 { "Today’s spend by node" }
            p { "Known cost in µUSD. Unpriced events remain unknown. Each tier and node is a separate subtotal." }
            table {
                thead { tr { th { "Node" } th { "Tier" } th { "Calls" } th { "Held" } th { "Known µUSD" } th { "Unpriced" } } }
                tbody { for row in &center.ledger.totals {
                    tr { td { {node_name(&row.node,row.goal_id.as_deref(),row.work_item_id.as_deref())} }
                        td { "{row.tier}" } td { "{row.calls}" } td { "{row.reserved}" }
                        td { {amount(row.microusd)} } td { "{row.unknown}" } }
                } }
            }
            if center.ledger.totals.len()>500 || center.limits.len()>500 { p { "Showing the first 501 entries per list." } }
            h3 { "Latest measured key result changes" }
            if center.outcomes.is_empty() { p { "No linked measurements yet." } }
            ul { for row in &center.outcomes { li { "{row.objective_id} / {row.key_result_id}: {row.value} · change "
                {row.delta.map_or_else(||"unknown".to_owned(),|n|format!("{n:+}"))} } } }
            details { summary { "Latest 100 cost events today" }
                ol { for row in &center.ledger.events { li {
                    "{row.requested_at} · " {row.goal_id.as_deref().unwrap_or("unassigned goal")} " / "
                    {row.work_item_id.as_deref().unwrap_or("unassigned item")} " · {row.tier} · {row.provider} {row.model} · "
                    if row.held { "held" } else { {amount(row.price)} " µUSD" }
                } } }
            }
            details { summary { "Record infrastructure cost" } ChargeForm { submit,disabled:sending() } }
        }
    }
}

#[component]
fn Decision(id:String,revision:i64,submit:Callback<Action>,disabled:bool)->Element {
    let path=format!("cost-approvals/{id}");
    let approve=format!("{path}/approve");
    let mut reason=use_signal(String::new);
    rsx! {
        button { r#type:"button",disabled,onclick:move |_| submit.call(Action { path:approve.clone(),data:json!({"expectedRevision":revision}) }),"Approve one retry" }
        form { onsubmit:move |event| { event.prevent_default();submit.call(Action { path:format!("{path}/dismiss"),data:json!({"expectedRevision":revision,"reason":reason()}) }); },
            label { "Dismissal reason" input { required:true,maxlength:1024,oninput:move |e|reason.set(e.value()) } }
            button { disabled,"Dismiss" }
        }
    }
}

#[component]
fn LimitForm(limits:Vec<Limit>,submit:Callback<Action>,disabled:bool)->Element {
    let mut node=use_signal(||"product".to_owned());
    let mut tier=use_signal(||"mid".to_owned());
    let mut id=use_signal(String::new);
    let mut limit=use_signal(String::new);
    rsx! {
        form { onsubmit:move |e| {
            e.prevent_default();
            let Ok(value)=limit().parse::<i64>() else { return; };
            let mut data=json!({"node":node(),"tier":tier(),"limit":value});
            if matches!(node().as_str(),"goal"|"workItem") { data["id"]=json!(id().trim()); }
            if let Some(row)=limits.iter().find(|r|r.node==node() && r.tier==tier()
                 && r.goal_id.as_deref().or(r.work_item_id.as_deref())==data["id"].as_str()) {
                data["expectedRevision"]=json!(row.revision);
            }
            submit.call(Action { path:"budget-center".to_owned(),data });
        },
            label { "Budget scope" select { value:node(),onchange:move |e| node.set(e.value()),
                option { value:"product","Product" } option { value:"owner","Owner" }
                option { value:"goal","Goal" } option { value:"workItem","Work item" }
            } }
            if matches!(node().as_str(),"goal"|"workItem") {
                label { "Goal or work item ID" input { required:true,maxlength:256,value:id(),oninput:move |e|id.set(e.value()) } }
            }
            label { "Tier" select { onchange:move |e|tier.set(e.value()), option { value:"mid","Mid" } option { value:"smart","Smart" } } }
            label { "Calls per day" input { r#type:"number",min:"1",max:"9007199254740991",required:true,oninput:move |e|limit.set(e.value()) } }
            button { disabled,"Save daily limit" }
        }
    }
}

#[component]
fn ChargeForm(submit:Callback<Action>,disabled:bool)->Element {
    let mut category=use_signal(||"electricity".to_owned());
    let mut id=use_signal(String::new);
    let mut cost=use_signal(String::new);
    rsx! {
        form { onsubmit:move |e| {
            e.prevent_default();
            let value=cost().parse::<i64>().ok();
            submit.call(Action { path:"budget-center".to_owned(),data:json!({"workItemId":id().trim(),"category":category(),"microusd":value}) });
        },
            label { "Work item ID" input { required:true,maxlength:256,oninput:move |e|id.set(e.value()) } }
            label { "Cost type" select { onchange:move |e|category.set(e.value()),
                for kind in ["electricity","startup","idle rental","storage","transfer"] { option { value:kind,"{kind}" } }
            } }
            label { "µUSD (leave blank if unknown)" input { r#type:"number",min:"1",max:"9007199254740991",oninput:move |e|cost.set(e.value()) } }
            button { disabled,"Record cost" }
        }
    }
}
