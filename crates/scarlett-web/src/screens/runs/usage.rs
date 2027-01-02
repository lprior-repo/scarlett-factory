use dioxus::prelude::*;

use super::model::{
    ModelUsage, RunUsage, UsageStage, cost, timing_duration, tokens, usage_empty,
};

#[component]
pub fn UsageView(usage: RunUsage) -> Element {
    rsx! {
        section { class: "runs-usage", aria_label: "Run usage",
            h2 { "Usage" }
            if let Some((title, description)) = usage_empty(&usage) {
                section { class: "runs-empty",
                    h3 { "{title}" }
                    p { "{description}" }
                }
            } else {
                div { class: "runs-table-scroll",
                    table { class: "runs-table",
                        caption { "Token use and cost by stage" }
                        thead { tr {
                            th { scope: "col", "Stage" }
                            th { scope: "col", "Model" }
                            th { scope: "col", "Tokens" }
                            th { scope: "col", "Run time" }
                            th { scope: "col", "Cost" }
                        } }
                        tbody {
                            for stage in &usage.stages {
                                UsageRow { key: "{stage.stage.id}", stage: stage.clone() }
                            }
                        }
                        tfoot { tr {
                            th { scope: "row", "Total" }
                            td { "All models" }
                            td { title: "Tokens in / out", {tokens(&usage.totals.usage)} }
                            td { {timing_duration(usage.totals.timing.wall_time_ms)} }
                            td { {cost(&usage.totals.usage)} }
                        } }
                    }
                }
                p { "Includes subagent tokens, each priced at the model it ran on." }
                if !usage.by_model.is_empty() {
                    h3 { "By model" }
                    div { class: "runs-table-scroll",
                        table { class: "runs-table",
                            thead { tr {
                                th { scope: "col", "Model" }
                                th { scope: "col", "Stages" }
                                th { scope: "col", "Tokens" }
                                th { scope: "col", "Cost" }
                            } }
                            tbody {
                                for model in sorted_models(&usage.by_model) {
                                    tr { key: "{model.model.model_id}",
                                        td { {model.model.label()} }
                                        td { "{model.stages}" }
                                        td { {tokens(&model.usage)} }
                                        td { {cost(&model.usage)} }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn UsageRow(stage: UsageStage) -> Element {
    rsx! {
        tr {
            th { scope: "row", "{stage.stage.name}" }
            td { {stage.model.as_ref().map_or_else(|| "—".to_owned(), |model| model.label())} }
            td { title: "Tokens in / out", {tokens(&stage.usage)} }
            td { {timing_duration(stage.timing.wall_time_ms)} }
            td { {if stage.model.is_some() { cost(&stage.usage) } else { "—".to_owned() }} }
        }
    }
}

pub fn sorted_models(models: &[ModelUsage]) -> Vec<ModelUsage> {
    let mut models = models.to_vec();
    models.sort_by(|left, right| {
        right
            .usage
            .cost
            .as_ref()
            .map_or(0, |cost| cost.usd_micros)
            .cmp(&left.usage.cost.as_ref().map_or(0, |cost| cost.usd_micros))
            .then_with(|| left.model.model_id.cmp(&right.model.model_id))
    });
    models
}
