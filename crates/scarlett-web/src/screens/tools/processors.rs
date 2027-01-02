use dioxus::prelude::*;
use serde_json::{Value, json};

use super::api::{ProcessorExecution, display_name, text};
use super::common::{
    CopyButton, ErrorNotice, JsonView, Loading, PHASES, ResourceError, RowKeyboard, ScreenContext,
    SearchInput, matches, message_role, phase_description, phase_label, phase_warning,
    processor_phases, request_id, truncated,
};

#[derive(Clone, Debug, PartialEq)]
struct ProcessorRunRequest {
    processor_id: String,
    execution: ProcessorExecution,
}

pub fn processor_href(project_id: Option<&str>, processor_id: &str, workflow: bool) -> String {
    if workflow {
        format!("/workflows/{}", super::api::encode(processor_id))
    } else {
        let prefix = project_id
            .map(|id| format!("/factories/{}", super::api::encode(id)))
            .unwrap_or_default();
        format!("{prefix}/processors/{}", super::api::encode(processor_id))
    }
}

#[component]
pub fn ProcessorsScreen(context: ScreenContext) -> Element {
    let client = context.client.clone();
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| 0usize);
    let mut retry = use_signal(|| 0usize);
    let processors = use_resource(move || {
        let client = client.clone();
        let _ = retry();
        async move { client.list_processors().await }
    });
    let loaded = processors.read();
    let content = match loaded.as_ref() {
        None => rsx! { Loading { label: "processors" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error: error.clone(), resource: "processors", onretry: move |_| retry += 1 } }
        }
        Some(Ok(processors)) => {
            let all = processors
                .iter()
                .filter(|processor| !processor_phases(processor).is_empty())
                .cloned()
                .collect::<Vec<_>>();
            let filtered = all
                .iter()
                .filter(|processor| matches(processor, &query()))
                .cloned()
                .collect::<Vec<_>>();
            rsx! {
                h1 { "Processors" }
                SearchInput { id: "processors-search", label: "Search processors", value: query(), onsearch: move |next: String| { query.set(next); selected.set(0); } }
                if all.is_empty() { section { h2 { "No Processors yet" } p { "Configure processors. Add input or output processors to your agents to transform messages." }
                    if let Some(href) = crate::external_links::configured_https(option_env!("SCARLETT_DOCUMENTATION_URL")) {
                        a { href, "Processors documentation" }
                    }
                } }
                else if filtered.is_empty() { p { "No Processors match your search" } }
                else { RowKeyboard { selected: selected(), count: filtered.len(), onchange: move |index| selected.set(index),
                    table { thead { tr { th { "Name" } th { "Description" } th { "Input" } th { "Input Step" } th { "Output Step" } th { "Output Stream" } th { "Output Result" } th { "Used by" } } }
                        tbody { for (index, processor) in filtered.iter().enumerate() {
                            ProcessorRow { processor: processor.clone(), index, selected, project_id: context.client.project_id().map(str::to_owned) }
                        } }
                    }
                } }
            }
        }
    };
    rsx! { section { class: "screen-screen screen-processors", {content} } }
}

#[component]
fn ProcessorRow(
    processor: Value,
    index: usize,
    selected: Signal<usize>,
    project_id: Option<String>,
) -> Element {
    let id = text(&processor, "id").to_owned();
    let phases = processor_phases(&processor);
    let workflow = processor
        .get("isWorkflow")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let href = processor_href(project_id.as_deref(), &id, workflow);
    let agents = processor
        .get("agentIds")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let configurations = processor
        .get("configurations")
        .and_then(Value::as_array)
        .map_or(agents, Vec::len);
    let navigator = use_navigator();
    let key_href = href.clone();
    rsx! { tr { key: "{id}", id: "screen-row-{index}", "data-row-index": "{index}", tabindex: "0", class: if selected() == index { "selected" } else { "" }, onfocus: move |_| selected.set(index),
        onkeydown: move |event: Event<KeyboardData>| if event.key() == Key::Enter { event.prevent_default(); let _ = navigator.push(key_href.clone()); },
        td { Link { to: href, "{truncated(display_name(&processor), 50)}" } }
        td { "{truncated(text(&processor, \"description\"), 200)}" }
        td { if phases.iter().any(|phase| phase == "input") { "✓" } }
        td { if phases.iter().any(|phase| phase == "inputStep") { "✓" } }
        td { if phases.iter().any(|phase| phase == "outputStep") { "✓" } }
        td { if phases.iter().any(|phase| phase == "outputStream") { "✓" } }
        td { if phases.iter().any(|phase| phase == "outputResult") { "✓" } }
        td { "{configurations}" }
    } }
}

fn optional_object(input: &str) -> Result<Option<Value>, String> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    super::common::parse_object(input).map(Some)
}

#[component]
pub fn ProcessorScreen(context: ScreenContext, processor_id: String) -> Element {
    let mut phase = use_signal(|| "inputStep".to_string());
    let mut configuration = use_signal(|| String::new());
    let mut message = use_signal(|| "Hello, this is a test message.".to_string());
    let mut request_context = use_signal(String::new);
    let mut config = use_signal(String::new);
    let mut result = use_signal(|| None::<Result<Value, String>>);
    let mut validation_error = use_signal(|| None::<String>);
    let mut running = use_signal(|| false);
    let mut execution_generation = use_signal(|| 0u64);
    let mut last_execution = use_signal(|| None::<ProcessorRunRequest>);
    use_drop(move || execution_generation += 1);
    let mut retry = use_signal(|| 0usize);
    let resource_client = context.client.clone();
    let resource_id = processor_id.clone();
    let processor = use_resource(move || {
        let client = resource_client.clone();
        let id = resource_id.clone();
        let _ = retry();
        async move { client.processor(&id).await }
    });
    let loaded = processor.read().clone();
    let can_execute = context.can_execute_tools();
    let action_client = context.client.clone();
    let run_processor = use_callback(move |request: ProcessorRunRequest| {
        running.set(true);
        result.set(None);
        validation_error.set(None);
        last_execution.set(Some(request.clone()));
        execution_generation += 1;
        let current = execution_generation();
        let client = action_client.clone();
        spawn(async move {
            let response = client
                .execute_processor(&request.processor_id, request.execution)
                .await
                .map_err(|error| error.to_string());
            if execution_generation() == current {
                running.set(false);
                result.set(Some(response));
            }
        });
    });
    let run_processor_retry = run_processor.clone();
    let retry_execution = move |_: ()| {
        let request = last_execution.peek().clone();
        if let Some(request) = request {
            run_processor_retry.call(request);
        } else {
            result.set(None);
        }
    };
    let content = match loaded {
        None => rsx! { Loading { label: "processor" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error, resource: "processors", onretry: move |_| retry += 1 } }
        }
        Some(Ok(None)) => rsx! { p { role: "alert", "Processor not found" } },
        Some(Ok(Some(processor))) => {
            if processor.get("isWorkflow").and_then(Value::as_bool) == Some(true) {
                let id = text(&processor, "id").to_owned();
                return rsx! { WorkflowRedirect { workflow_id: id } };
            }
            let phases = processor_phases(&processor);
            let selected_phase = if phases.contains(&phase()) {
                phase()
            } else {
                phases
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "inputStep".into())
            };
            let warning = phase_warning(&selected_phase);
            let unsupported = !phases.contains(&selected_phase);
            let configurations = processor
                .get("configurations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let selected_configuration = if configuration().is_empty() {
                configurations
                    .first()
                    .map(|item| text(item, "agentId").to_owned())
                    .unwrap_or_default()
            } else {
                configuration()
            };
            let agents = configurations
                .iter()
                .map(|item| text(item, "agentId"))
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            rsx! {
                h1 { "{display_name(&processor)}" }
                p { "{text(&processor, \"description\")}" }
                p { class: "screen-phase-description", "{phase_description(&selected_phase)}" }
                label { r#for: "processor-phase", "Phase" }
                select { id: "processor-phase", value: "{selected_phase}", onchange: move |event| { phase.set(event.value()); result.set(None); last_execution.set(None); running.set(false); execution_generation += 1; },
                    for item in PHASES { option { key: "{item}", value: "{item}", selected: selected_phase == item, disabled: !phases.iter().any(|phase| phase == item), "{phase_label(item)}" } }
                }
                if configurations.len() > 1 {
                    label { r#for: "processor-agent", "Agent Configuration" }
                    select { id: "processor-agent", value: "{selected_configuration}", onchange: move |event| { configuration.set(event.value()); result.set(None); last_execution.set(None); running.set(false); execution_generation += 1; },
                        for item in &configurations { option { key: "{text(item, \"agentId\")}", value: "{text(item, \"agentId\")}", selected: selected_configuration == text(item, "agentId"), "{text(item, \"agentName\")}" } }
                    }
                }
                if let Some(warning) = warning { p { role: "alert", "{warning}" } }
                label { r#for: "processor-message", "Test Message" }
                textarea { id: "processor-message", value: "{message()}", oninput: move |event| message.set(event.value()) }
                label { r#for: "processor-context", "Request context (optional JSON object)" }
                textarea { id: "processor-context", value: "{request_context()}", oninput: move |event| request_context.set(event.value()) }
                label { r#for: "processor-config", "Processor configuration (optional JSON object)" }
                textarea { id: "processor-config", value: "{config()}", oninput: move |event| config.set(event.value()) }
                if !can_execute { p { role: "alert", "You don't have permission to run processors." } }
                button { r#type: "button", disabled: !can_execute || running() || warning.is_some() || unsupported, onclick: move |_| {
                    let parameters = optional_object(&request_context()).and_then(|context| {
                        optional_object(&config()).map(|config| (context, config))
                    });
                    let (request_context, config) = match parameters {
                        Ok(parameters) => parameters,
                        Err(error) => {
                            last_execution.set(None);
                            result.set(None);
                            validation_error.set(Some(error));
                            return;
                        }
                    };
                    let execution = ProcessorExecution { phase: selected_phase.clone(), messages: vec![json!({"id": request_id(), "role": message_role(&selected_phase), "content": message()})], agent_id: (!selected_configuration.is_empty()).then_some(selected_configuration.clone()), request_context, config };
                    run_processor.call(ProcessorRunRequest { processor_id: text(&processor, "id").to_owned(), execution });
                }, if running() { "Running…" } else { "Run processor" } }
                if let Some(error) = validation_error() { p { role: "alert", "{error}" } }
                if let Some(response) = result() {
                    match response {
                        Err(error) => rsx! { ErrorNotice { message: error, onretry: retry_execution } },
                        Ok(value) => {
                            let success = value.get("success").and_then(Value::as_bool).unwrap_or(false);
                            let tripwire = value.get("tripwire").and_then(|tripwire| tripwire.get("triggered")).and_then(Value::as_bool).unwrap_or(false);
                            rsx! { section { class: "screen-processor-result",
                                span { class: "screen-badge", if success { "Success" } else { "Failed" } }
                                if tripwire { span { class: "screen-badge", "Tripwire Triggered" } }
                                if let Some(reason) = value.get("tripwire").and_then(|tripwire| tripwire.get("reason")).and_then(Value::as_str) { p { role: "note", "Tripwire Reason: {reason}" } }
                                if let Some(error) = value.get("error").and_then(Value::as_str) { p { role: "alert", "{error}" } }
                                JsonView { value: value.clone() }
                                CopyButton { value: value.to_string(), label: "Copy JSON result to clipboard", success: "Copied" }
                            } }
                        }
                    }
                }
                footer { "Attached to {agents} agents" }
            }
        }
    };
    rsx! { section { class: "screen-screen screen-processor", {content} } }
}

#[component]
fn WorkflowRedirect(workflow_id: String) -> Element {
    let navigator = use_navigator();
    use_effect(use_reactive!(|workflow_id| {
        let _ = navigator.replace(format!("/workflows/{}", super::api::encode(&workflow_id)));
    }));
    rsx! { p { role: "status", "Opening workflow…" } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_links_stay_in_the_factory_and_workflows_use_the_real_route() {
        assert_eq!(
            processor_href(Some("factory one"), "agents-md-injector", false),
            "/factories/factory%20one/processors/agents-md-injector"
        );
        assert_eq!(
            processor_href(Some("f1"), "workflow", true),
            "/workflows/workflow"
        );
    }

    #[test]
    fn execution_uses_the_selected_phase_and_role() {
        let phase = "outputResult";
        let execution = ProcessorExecution {
            phase: phase.into(),
            messages: vec![json!({"role": message_role(phase), "content": "hello"})],
            agent_id: None,
            request_context: None,
            config: None,
        };
        assert_eq!(
            serde_json::to_value(execution).unwrap()["messages"][0]["role"],
            "assistant"
        );
    }
}
