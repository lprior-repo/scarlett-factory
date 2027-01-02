use std::{collections::BTreeMap, sync::Arc};

use dioxus::{core::Task, prelude::*};

use super::super::{
    AccessContext,
    api::{Model, ModelTestState, PlatformClient, Provider, filter_models, model_test_result},
    components::{error_notice, intro, panel, shell, skeleton, use_remote},
    format::{format_context_window, format_tokens_per_second},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepProgress {
    pub done: usize,
    pub total: usize,
    pub ok: usize,
    pub failed: usize,
}

impl SweepProgress {
    pub fn running(&self) -> bool {
        self.done < self.total
    }

    pub fn finish(&mut self, state: &ModelTestState) {
        self.done += 1;
        match state {
            ModelTestState::Ok => self.ok += 1,
            ModelTestState::Failed(_) => self.failed += 1,
            ModelTestState::Queued | ModelTestState::Running => {}
        }
    }
}

pub fn models_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let mut retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let load_project_id = project_id.clone();
    let providers = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = load_project_id.clone();
        Box::pin(async move { client.providers(&project_id).await })
    });
    let body = rsx! {
        div { class: "administration-models",
            {intro("LLM providers configured on this Scarlett server.")}
            {match &providers {
                super::super::components::Remote::Loading => skeleton(),
                super::super::components::Remote::Ready(providers) => rsx! {
                    {providers_panel(providers, &project_id)}
                    {models_panel(client.clone(), providers, access.clone(), retry)}
                },
                super::super::components::Remote::Failed { error, retained } => rsx! {
                    {error_notice(error, EventHandler::new(move |()| retry += 1), retained.is_some())}
                    if let Some(providers) = retained {
                        {providers_panel(providers, &project_id)}
                        {models_panel(client.clone(), providers, access.clone(), retry)}
                    }
                },
            }}
        }
    };
    shell("Models", access.project_id.as_deref(), Some("Models"), body)
}

fn providers_panel(providers: &[Provider], project_id: &str) -> Element {
    let mut expanded = use_signal(|| false);
    let toggle_label = if expanded() { "Hide" } else { "Show" };
    let configured = providers
        .iter()
        .filter(|provider| provider.configured)
        .collect::<Vec<_>>();
    let unconfigured = providers
        .iter()
        .filter(|provider| !provider.configured)
        .collect::<Vec<_>>();
    let priority = configured
        .iter()
        .max_by_key(|provider| provider.priority)
        .map(|provider| provider.id.as_str());
    let show_unconfigured = configured.is_empty() || expanded();
    let show_toggle = !configured.is_empty() && !unconfigured.is_empty();
    let units = if unconfigured.len() == 1 {
        "provider"
    } else {
        "providers"
    };
    let body = if providers.is_empty() {
        rsx! { p { class: "administration-empty", "No LLM providers in the catalog." } }
    } else {
        rsx! {
            for provider in configured {
                {provider_row(provider, priority == Some(provider.id.as_str()), project_id)}
            }
            if show_unconfigured {
                for provider in unconfigured.iter() {
                    {provider_row(provider, false, project_id)}
                }
            }
            if show_toggle {
                button {
                    r#type: "button",
                    aria_expanded: expanded(),
                    onclick: move |_| expanded.toggle(),
                    "{toggle_label} {unconfigured.len()} unconfigured {units}"
                }
            }
        }
    };
    panel("Providers", body)
}

fn provider_row(provider: &Provider, priority: bool, project_id: &str) -> Element {
    let count = format!(
        "{} {}",
        provider.model_count,
        if provider.model_count == 1 {
            "model"
        } else {
            "models"
        }
    );
    let status = if provider.configured {
        "Configured"
    } else {
        "Not configured"
    };
    let name = provider.name().to_owned();
    let id = provider.id.clone();
    let api_key_url = provider.api_key_url.clone();
    let configured = provider.configured;
    let secret_href = if configured {
        None
    } else {
        provider.expected_secret_name.as_deref().map(|name| {
            format!(
                "/dioxus/factories/{}/settings/secrets/new?name={}",
                crate::api::encode(project_id),
                crate::api::encode(name),
            )
        })
    };
    rsx! {
        div { class: "administration-provider-row",
            span { class: "administration-provider-logo", aria_hidden: "true", "{name.chars().next().unwrap_or('?')}" }
            div {
                strong { "{name}" }
                if priority { {super::super::components::badge("Priority")} }
                p { "{count}" }
            }
            div {
                span { class: "administration-dot", aria_hidden: "true", if configured { "●" } else { "○" } }
                "{status}"
                if !configured && let Some(url) = api_key_url.as_deref() {
                    a { href: "{url}", target: "_blank", rel: "noreferrer", "Get API key →" }
                }
                if let Some(href) = secret_href {
                    a { href, "Add secret →" }
                }
                span { hidden: true, "{id}" }
            }
        }
    }
}

fn models_panel(
    client: Arc<dyn PlatformClient>,
    providers: &[Provider],
    access: AccessContext,
    mut retry: Signal<u64>,
) -> Element {
    let mut provider_filter = use_signal(String::new);
    let mut search = use_signal(String::new);
    let sort_key = use_signal(|| "provider");
    let descending = use_signal(|| false);
    let mut results = use_signal(BTreeMap::<String, ModelTestState>::new);
    let mut sweep = use_signal(|| None::<SweepProgress>);
    let mut sweep_task = use_signal(|| None::<Task>);
    let mut sweep_generation = use_signal(|| 0_u64);
    let mut confirm_sweep = use_signal(|| false);
    let mut applied_search = use_signal(String::new);
    let mut search_task = use_signal(|| None::<Task>);
    let mut search_generation = use_signal(|| 0_u64);
    let load_client = client.clone();
    let load_provider = provider_filter;
    let load_search = applied_search;
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_project_id = project_id.clone();
    let models = use_remote(retry, move || {
        let client = load_client.clone();
        let provider = load_provider();
        let query = load_search();
        let project_id = load_project_id.clone();
        Box::pin(async move { client.models(&project_id, &provider, &query).await })
    });
    let remote_models = models.data().cloned().unwrap_or_default();
    let provider_names = providers
        .iter()
        .map(|provider| (provider.id.clone(), provider.name().to_owned()))
        .collect::<BTreeMap<_, _>>();
    let mut rows = filter_models(&remote_models, &provider_filter(), &applied_search());
    sort_models(&mut rows, sort_key(), descending(), &provider_names);
    let running = sweep.read().as_ref().is_some_and(SweepProgress::running);
    let confirm_needed = confirm_sweep();
    let test_label = if running {
        let progress = sweep.read();
        let progress = progress.as_ref();
        format!(
            "Stop testing ({}/{})",
            progress.map_or(0, |progress| progress.done),
            progress.map_or(0, |progress| progress.total)
        )
    } else if confirm_needed {
        format!("Confirm: test {} models", rows.len())
    } else {
        "Test models".to_owned()
    };
    let empty_label = if !provider_filter().is_empty() || !applied_search().is_empty() {
        "No matching models from configured providers."
    } else {
        "No configured providers yet — add a provider above to enable models."
    };
    let rows_empty = rows.is_empty();
    let body = rsx! {
        section { class: "administration-models-section",
            header {
                h2 { "Models" }
                select {
                    aria_label: "Provider",
                    value: "{provider_filter()}",
                    onchange: move |event| {
                        provider_filter.set(event.value());
                        confirm_sweep.set(false);
                    },
                    option { value: "", "All providers" }
                    for provider in providers.iter().filter(|provider| provider.configured) {
                        option { key: "{provider.id}", value: "{provider.id}", "{provider.name()}" }
                    }
                }
                input {
                    r#type: "search",
                    name: "model-search",
                    aria_label: "Search models",
                    placeholder: "Search models…",
                    value: "{search()}",
                    oninput: move |event| {
                        let text = event.value();
                        search.set(text.clone());
                        confirm_sweep.set(false);
                        let my_generation = {
                            let mut generation = search_generation.write();
                            *generation += 1;
                            *generation
                        };
                        if let Some(task) = search_task.write().take() {
                            task.cancel();
                        }
                        let generation_for_task = search_generation;
                        let mut applied_for_task = applied_search;
                        let task = spawn(async move {
                            gloo_timers::future::TimeoutFuture::new(300).await;
                            if *generation_for_task.peek() != my_generation {
                                return;
                            }
                            applied_for_task.set(text);
                        });
                        search_task.set(Some(task));
                    },
                }
                if let Some(progress) = sweep.read().as_ref().filter(|progress| !progress.running()) {
                    span { role: "status", "{progress.ok} ok · {progress.failed} failed" }
                }
                button {
                    r#type: "button",
                    disabled: !running && rows_empty,
                    title: if running { "Stop the remaining probes" } else { "Each test calls the provider and may cost money" },
                    onclick: move |_| {
                        if running {
                            if let Some(task) = sweep_task.write().take() {
                                task.cancel();
                            }
                            *sweep_generation.write() += 1;
                            sweep.set(None);
                            confirm_sweep.set(false);
                            return;
                        }
                        if rows.is_empty() { return; }
                        if !confirm_sweep() {
                            confirm_sweep.set(true);
                            return;
                        }
                        confirm_sweep.set(false);
                        let test_client = client.clone();
                        let offerings = rows.clone();
                        let project_id = project_id.clone();
                        let my_generation = {
                            let mut generation = sweep_generation.write();
                            *generation += 1;
                            *generation
                        };
                        results.set(offerings.iter().map(|model| (model.key(), ModelTestState::Queued)).collect());
                        sweep.set(Some(SweepProgress { total: offerings.len(), ..SweepProgress::default() }));
                        let generation_for_task = sweep_generation;
                        let task = spawn(async move {
                            for model in offerings {
                                if *generation_for_task.peek() != my_generation { return; }
                                if let Some(current) = results.write().get_mut(&model.key()) { *current = ModelTestState::Running; }
                                let result = test_client.test_model(&project_id, &model.provider, &model.id).await;
                                if *generation_for_task.peek() != my_generation { return; }
                                let state = model_test_result(&model, result);
                                results.write().insert(model.key(), state.clone());
                                if let Some(progress) = sweep.write().as_mut() { progress.finish(&state); }
                            }
                        });
                        sweep_task.set(Some(task));
                    },
                    "{test_label}"
                }
                if confirm_needed && !running {
                    span { role: "status", class: "administration-muted",
                        "Each test sends a real request to the provider and may cost money. Click again to start, or change the filter to cancel."
                    }
                    button {
                        r#type: "button",
                        onclick: move |_| confirm_sweep.set(false),
                        "Cancel"
                    }
                }
            }
            if let Some(error) = models.error() {
                {error_notice(error, EventHandler::new(move |()| retry += 1), models.data().is_some())}
            }
            if matches!(models, super::super::components::Remote::Loading) {
                {skeleton()}
            } else if rows.is_empty() {
                p { class: "administration-empty",
                    "{empty_label}"
                }
            } else {
                table {
                    thead { tr {
                        {sort_header("Provider", "provider", sort_key, descending)}
                        {sort_header("Model", "model", sort_key, descending)}
                        {sort_header("Context", "context", sort_key, descending)}
                        {sort_header("Speed", "speed", sort_key, descending)}
                        th { scope: "col", "Test" }
                    } }
                    tbody {
                        for model in rows.iter() {
                            tr { key: "{model.key()}",
                                td { "{provider_names.get(&model.provider).cloned().unwrap_or_else(|| model.provider.clone())}" }
                                td {
                                    span { class: "administration-mono", "{model.id}" }
                                    for alias in model.aliases.iter() { span { key: "{alias}", class: "administration-alias", "{alias}" } }
                                    if model.default { {super::super::components::badge("Default")} }
                                    if model.small_default { {super::super::components::badge("Small")} }
                                }
                                td { "{format_context_window(model.limits.context_window)}" }
                                td { "{format_tokens_per_second(model.estimated_output_tps)}" }
                                td {
                                    {match results.read().get(&model.key()) {
                                        None => rsx! { span { "—" } },
                                        Some(ModelTestState::Queued) => rsx! { span { aria_label: "Queued", "Queued" } },
                                        Some(ModelTestState::Running) => rsx! { span { aria_label: "Testing", "Testing…" } },
                                        Some(ModelTestState::Ok) => rsx! { span { aria_label: "Ok", "Ok" } },
                                        Some(ModelTestState::Failed(message)) => rsx! { span { aria_label: "Failed: {message}", title: "{message}", "Failed: {message}" } },
                                    }}
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    body
}

fn sort_header(
    label: &'static str,
    key: &'static str,
    mut sort_key: Signal<&'static str>,
    mut descending: Signal<bool>,
) -> Element {
    rsx! {
        th { scope: "col", aria_sort: if sort_key() == key { if descending() { "descending" } else { "ascending" } } else { "none" },
            button { r#type: "button", onclick: move |_| {
                if sort_key() == key { descending.toggle(); } else { sort_key.set(key); descending.set(false); }
            }, "{label}" }
        }
    }
}

fn sort_models(
    models: &mut [Model],
    key: &str,
    descending: bool,
    names: &BTreeMap<String, String>,
) {
    models.sort_by(|left, right| {
        let ordering = match key {
            "model" => left.id.cmp(&right.id),
            "context" => left.limits.context_window.cmp(&right.limits.context_window),
            "speed" => left
                .estimated_output_tps
                .unwrap_or(f64::NEG_INFINITY)
                .total_cmp(&right.estimated_output_tps.unwrap_or(f64::NEG_INFINITY)),
            _ => names
                .get(&left.provider)
                .unwrap_or(&left.provider)
                .cmp(names.get(&right.provider).unwrap_or(&right.provider)),
        };
        let ordering = ordering.then_with(|| left.id.cmp(&right.id));
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::administration::{
        api::{ModelLimits, ProbeError, ProbeOutcome, ProbeReport},
        components::render,
    };

    fn provider(id: &str, configured: bool, priority: i64) -> Provider {
        Provider {
            id: id.into(),
            display_name: String::new(),
            priority,
            model_count: 2,
            configured,
            api_key_url: Some("https://example.test/key".into()),
            expected_secret_name: Some("API KEY".into()),
        }
    }

    fn model(id: &str, configured: bool) -> Model {
        Model {
            id: id.into(),
            provider: "one".into(),
            display_name: id.into(),
            limits: ModelLimits {
                context_window: 128_000,
            },
            estimated_output_tps: Some(85.9),
            aliases: vec!["oracle".into()],
            default: true,
            small_default: false,
            configured,
        }
    }

    #[component]
    fn ProvidersFixture(providers: Vec<Provider>) -> Element {
        providers_panel(&providers, "factory one")
    }

    #[test]
    fn providers_render_priority_empty_and_expanded_copy() {
        let providers = vec![provider("one", true, 1), provider("two", false, 2)];
        let mut dom = VirtualDom::new_with_props(ProvidersFixture, ProvidersFixtureProps { providers });
        dom.rebuild_to_vec();
        let text = dioxus_ssr::render(&dom);
        assert!(text.contains("Priority"));
        assert!(text.contains("Configured"));
        assert!(!text.contains("Not configured"));
        assert!(text.contains("Show 1 unconfigured provider"));
        assert!(!text.contains("Add secret"));

        crate::playground::routed_tests::click(&dom, "Show 1 unconfigured provider");
        dom.render_immediate_to_vec();
        let expanded = dioxus_ssr::render(&dom);
        assert!(expanded.contains("Not configured"));
        assert!(expanded.contains("Hide 1 unconfigured provider"));
        assert!(expanded.contains("href=\"/dioxus/factories/factory%20one/settings/secrets/new?name=API%20KEY\""));
        assert!(
            render(rsx! { ProvidersFixture { providers: vec![] } })
                .contains("No LLM providers in the catalog.")
        );
    }

    #[test]
    fn catalog_filters_hide_unconfigured_and_report_no_match() {
        assert_eq!(
            filter_models(&[model("alpha", true), model("hidden", false)], "", "").len(),
            1
        );
        assert!(filter_models(&[model("alpha", true)], "", "zzz-no-match").is_empty());
    }

    #[test]
    fn sweep_counts_ok_failed_and_route_mismatch() {
        let offering = model("alpha", true);
        let mismatch = ProbeReport {
            route: Some("one/other".into()),
            outcome: ProbeOutcome::Passed,
        };
        let mismatch = model_test_result(&offering, Ok(mismatch));
        assert_eq!(
            mismatch,
            ModelTestState::Failed("Server tested unexpected offering one/other".into())
        );
        let denied = ProbeReport {
            route: None,
            outcome: ProbeOutcome::Failed {
                error: ProbeError {
                    message: "denied".into(),
                },
            },
        };
        let denied = model_test_result(&offering, Ok(denied));
        let mut progress = SweepProgress {
            total: 2,
            ..SweepProgress::default()
        };
        progress.finish(&ModelTestState::Ok);
        progress.finish(&denied);
        assert_eq!(
            progress,
            SweepProgress {
                done: 2,
                total: 2,
                ok: 1,
                failed: 1
            }
        );
        assert!(!progress.running());
    }

    #[test]
    fn sorting_uses_provider_name_and_stable_model_tiebreak() {
        let mut rows = vec![model("z", true), model("a", true)];
        let names = BTreeMap::from([("one".to_owned(), "Provider".to_owned())]);
        sort_models(&mut rows, "model", false, &names);
        assert_eq!(rows[0].id, "a");
        sort_models(&mut rows, "model", true, &names);
        assert_eq!(rows[0].id, "z");
    }
}
