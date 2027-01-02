use dioxus::prelude::*;
use serde_json::{Value, json};
use crate::{api, shell::ErrorNotice};

const EXAMPLE: &str = r#"{
  "kind": "hill", "claim": "", "constraint": "",
  "workload": [], "incumbent": "", "intervention": "",
  "evaluator": "", "primary": "", "metric": "higher",
  "guards": {}, "budget": 0, "repeats": 2, "noise": 0,
  "rollback": ""
}"#;

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).map_or_else(|_| value.to_string(), |v| v)
}

fn label<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().map_or("—", |v| v)
}

fn rows<'a>(value:&'a Value, field:&str) -> &'a [Value] {
    value[field].as_array().map_or(&[],Vec::as_slice)
}

#[component]
pub(super) fn Laboratory(project_id: String) -> Element {
    let mut busy=use_signal(||false);
    let mut error=use_signal(||None::<String>);
    let mut detail=use_signal(||Value::Null);
    let mut history=use_signal(||Value::Null);
    let send=use_callback(move |body:Value| {
        if busy() { return; }
        let project=project_id.clone();
        let url=format!("{}/{}/goals/improvement-decisions",api::PROJECTS,api::encode(&project));
        busy.set(true);
        error.set(None);
        spawn(async move {
            match api::post_project::<Value>(&url,&project,&body).await {
                Ok(value) if value.get("studies").is_some() => { history.set(value); detail.set(Value::Null); }
                Ok(value) if value.get("sharePercent").is_some() => { history.write()["reserve"]=value; }
                Ok(value) => detail.set(value),
                Err(err) => error.set(Some(err.to_string())),
            }
            busy.set(false);
        });
    });
    let recent=history.read();
    let selected=detail.read();
    let selection=if selected.get("group").is_some() { label(&selected["group"],"id") } else { label(&selected,"id") };
    let mut interruption=use_signal(String::new);
    rsx! {
        details { class:"operations-laboratory",
            summary { "Experiments and variants · owner controls" }
            if let Some(message)=error() { ErrorNotice { message } }
            if busy() { p { role:"status", "Updating experiment records…" } }
            button { r#type:"button", disabled:busy(), onclick:move |_| send.call(json!({"lab":"recent"})), "Load recent experiments and reserve" }
            if !recent.is_null() {
                p { "Improvement reserve: " {recent["reserve"]["sharePercent"].to_string()} "% · set in project goals at monthly review" }
                if recent["reserve"]["interrupted"]==true {
                    button { disabled:busy(), onclick:move |_| send.call(json!({"lab":"restore"})), "Restore reservation" }
                } else {
                    label { "Recovery or budget interruption reason" input { maxlength:"256", value:"{interruption}", oninput:move |e| interruption.set(e.value()) } }
                    button { disabled:busy() || interruption.read().trim().is_empty(), onclick:move |_| send.call(json!({"lab":"interrupt","reason":interruption()})), "Record interruption" }
                }
                details { summary { "Interruption history" } pre { {pretty(&recent["reserve"]["history"])} } }
                if recent["removalDue"]==true { p { "Quarterly removal review due. Reassess after any model upgrade or price drop." } }
                if rows(&recent,"studies").is_empty() && rows(&recent,"groups").is_empty() { p { "No registered experiments yet." } }
                for study in rows(&recent,"studies") {
                    { let id=label(study,"id").to_owned(); rsx! {
                        div { key:"study-{id}",
                            button { disabled:busy(), onclick:move |_| send.call(json!({"lab":"inspect","id":id})), {label(study,"claim")} }
                            " · " {label(study,"verdict")} " · " {label(study,"decision")}
                            if study["rolledBack"]==true { strong { " · reverted on live evidence" } }
                        }
                    } }
                }
                for group in rows(&recent,"groups") {
                    { let id=label(group,"id").to_owned(); rsx! {
                        div { key:"group-{id}", button { disabled:busy(), onclick:move |_| send.call(json!({"lab":"compare","id":id})), "Compare variants: " {label(group,"claim")} } }
                    } }
                }
            }
            Start { send, busy:busy() }
            if !selected.is_null() {
                Evidence { key:"{selection}", result:(*selected).clone(), send, busy:busy() }
            }
        }
    }
}

#[component]
fn Start(send:Callback<Value>,busy:bool) -> Element {
    let mut protocol=use_signal(||EXAMPLE.to_owned());
    let mut card=use_signal(String::new);
    let mut budget=use_signal(String::new);
    let mut per_arm=use_signal(String::new);
    let mut approaches=use_signal(String::new);
    let mut failure=use_signal(||None::<String>);
    rsx! {
        details {
            summary { "Register an experiment" }
            p { "Enter a hill, tuning, factorial, rule or removal protocol. Freeze 2–32 lowercase case IDs, 2–8 repeats, guardrail maxima, microUSD ceiling and normal variation. Runs stop on failure, guardrail breach, exhausted budget or the fixed sample count." }
            p { "Metrics: higher, lower, clauses_per_dollar or net_inference. Factorial requires retrieval and tier. Removal requires accepted bead IDs, clauses_per_dollar, removalReason and trigger (quarterly, better_model or price_drop)." }
            label { "Frozen protocol (JSON)" textarea { rows:"12", maxlength:"30000", value:"{protocol}", oninput:move |e| protocol.set(e.value()) } }
            button { disabled:busy, onclick:move |_| {
                match serde_json::from_str::<Value>(&protocol.read()) {
                    Ok(p) => { failure.set(None); send.call(json!({"lab":"register","protocol":p})); }
                    Err(e) => failure.set(Some(e.to_string())),
                }
            }, "Freeze protocol and start" }
        }
        details {
            summary { "Start a variant group" }
            p { "Choose an unstarted Rust card on an uncertain or incubation goal. The first approach uses this card. Start the siblings through the board and record each head against the same baseline in outcome samples." }
            label { "Source card UUID" input { value:"{card}", oninput:move |e| card.set(e.value()) } }
            label { "Goal budget UUID" input { value:"{budget}", oninput:move |e| budget.set(e.value()) } }
            label { "Maximum microUSD per sibling" input { r#type:"number", min:"1", value:"{per_arm}", oninput:move |e| per_arm.set(e.value()) } }
            label { "Two or three approaches, one per line" textarea { rows:"3", value:"{approaches}", oninput:move |e| approaches.set(e.value()) } }
            button { disabled:busy, onclick:move |_| {
                let Ok(amount)=per_arm.read().parse::<i64>() else { failure.set(Some("Enter an integer ceiling".into())); return; };
                failure.set(None);
                let notes=approaches.read();
                let arms:Vec<_>=notes.lines().map(str::trim).collect();
                send.call(json!({"lab":"variants","card":card(),"budgetId":budget(),"perArm":amount,"approaches":arms}));
            }, "Create sibling cards" }
        }
        if let Some(message)=failure() { ErrorNotice { message } }
    }
}

fn capture(result:&Value) -> Value {
    let next=&result["next"];
    let mut guards=result["protocol"]["guards"].clone();
    if let Some(values)=guards.as_object_mut() { for v in values.values_mut() { *v=Value::Null; } }
    let mut entry=json!({"ordinal":next["ordinal"],"case":next["case"],"arm":next["arm"],"cache":next["cache"],
        "run":"","model":"","hardware":"","policy":result["protocol"]["evaluator"],"evidence":"","value":null,"failure":null,
        "guards":guards,"cost":null,"compilerMs":null,"verificationMs":null,"elapsedMs":null,"clauses":null,"defects":null,
        "disagreements":null,"holdouts":null,"ownerMinutes":null,"guarantees":null});
    if result["protocol"]["kind"]=="rule" { entry["avoided"]=Value::Null; entry["maintenance"]=Value::Null; entry["verificationCost"]=Value::Null; }
    if next.is_null() { entry["ordinal"]=json!(rows(result,"live").len()); entry["arm"]=result["decision"]["winner"].clone(); }
    entry
}

#[component]
fn Evidence(result:Value,send:Callback<Value>,busy:bool) -> Element {
    let mut reason=use_signal(String::new);
    let group=&result["group"];
    let study=group.is_null();
    let id=if study { label(&result,"id") } else { label(group,"id") };
    let analysis=&result["analysis"];
    let open=if study { result["decision"].is_null() } else { group["decidedAt"].is_null() };
    let can_keep=if study { analysis["verdict"]=="confirmed" && result["protocol"]["kind"]!="tuning" } else { !result["recommended"].is_null() };
    let live=result["decision"]["decision"]=="keep" && !rows(&result,"live").iter().any(|v|v["decision"]=="roll_back");
    let inspect=json!({"lab":if study {"inspect"} else {"compare"},"id":id});
    let mut keep=if study {json!({"lab":"decide","id":id,"decision":"keep"})} else {json!({"lab":"select","id":id,"winner":result["recommended"]})};
    let mut revert=if study {json!({"lab":"decide","id":id,"decision":"roll_back"})} else {json!({"lab":"select","id":id,"winner":null})};
    let key=format!("{id}:{}:{}",analysis["count"],rows(&result,"live").len());
    rsx! {
        article {
            h4 { "Evidence · {id}" }
            button { disabled:busy, onclick:move |_| send.call(inspect.clone()), "Refresh evidence" }
            if study {
                p { {label(&result["protocol"],"claim")} " · " {label(analysis,"verdict")} " · Recorded configuration: " {label(&result,"active")} }
                p { "Gains are paired against current; low and high show two standard errors across cases." }
                pre { {pretty(analysis)} }
                details { summary { "Frozen protocol, adverse runs and live checks" } pre { {pretty(&result)} } }
                if !result["next"].is_null() || live {
                    Capture { key:"{key}", id:id.to_owned(), send, busy, live, initial:pretty(&capture(&result)) }
                }
            } else {
                pre { {pretty(&result)} }
                if open && !can_keep { p { "Waiting for reviewed heads, settled runs, and comparable baseline and checkpoint evidence." } }
            }
            if open {
                label { "Decision reason" input { maxlength:"256", value:"{reason}", oninput:move |e| reason.set(e.value()) } }
                button { disabled:busy || !can_keep || reason.read().trim().is_empty(), onclick:move |_| {
                    keep["reason"]=json!(reason()); send.call(keep.clone());
                }, if study { "Keep winner" } else { "Approve recommended winner and cancel siblings" } }
                button { disabled:busy || reason.read().trim().is_empty(), onclick:move |_| {
                    revert["reason"]=json!(reason()); send.call(revert.clone());
                }, if study { "Roll back to incumbent" } else { "Cancel all by design" } }
            }
        }
    }
}

#[component]
fn Capture(id:String,send:Callback<Value>,busy:bool,live:bool,initial:String) -> Element {
    let mut entry=use_signal(move ||initial);
    let mut error=use_signal(||None::<String>);
    rsx! {
        p { "Enter the evaluator's measurements, run UUID, hardware and evidence reference. Use microUSD for costs. Record failures instead of dropping them." }
        label { "Run evidence (JSON)" textarea { rows:"18", value:"{entry}", oninput:move |e| entry.set(e.value()) } }
        button { disabled:busy, onclick:move |_| {
            match serde_json::from_str::<Value>(&entry.read()) {
                Ok(o) => { error.set(None); send.call(json!({"lab":if live {"recheck"} else {"observe"},"id":id,"observation":o})); }
                Err(e) => error.set(Some(e.to_string())),
            }
        }, if live { "Check live guardrails" } else { "Record scheduled run" } }
        if let Some(message)=error() { ErrorNotice { message } }
    }
}
