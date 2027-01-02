use dioxus::prelude::*;

use super::editor::InsightsSidebar;
use super::ports::InsightsPort;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryTemplate {
    pub title: &'static str,
    pub description: &'static str,
    pub sql: &'static str,
}

pub const TEMPLATES: [QueryTemplate; 3] = [
    QueryTemplate {
        title: "Run duration by workflow",
        description: "Average execution time and run count per workflow",
        sql: "SELECT workflow_name, AVG(duration_seconds) as avg_duration,\n       COUNT(*) as run_count\nFROM runs\nGROUP BY workflow_name\nORDER BY avg_duration DESC\nLIMIT 20",
    },
    QueryTemplate {
        title: "Daily failure rate",
        description: "Failures, totals, and failure percentage by day",
        sql: "SELECT date_trunc('day', created_at) as day,\n       COUNT(*) FILTER (WHERE status = 'failed') as failures,\n       COUNT(*) as total,\n       ROUND(100.0 * COUNT(*) FILTER (WHERE status = 'failed') / COUNT(*), 1) as failure_rate\nFROM runs\nGROUP BY 1\nORDER BY 1 DESC\nLIMIT 30",
    },
    QueryTemplate {
        title: "Top repos by activity",
        description: "Run count and code churn per repository",
        sql: "SELECT repo, COUNT(*) as runs, SUM(additions) as total_additions,\n       SUM(deletions) as total_deletions\nFROM runs\nGROUP BY repo\nORDER BY runs DESC",
    },
];

#[component]
pub fn NewInsight(project_id: String, api: InsightsPort) -> Element {
    let mut prompt = use_signal(String::new);
    rsx! {
        div { class: "insights-layout",
        InsightsSidebar { project_id: project_id.clone(), api, revision: 0 }
        section { class: "new-insight", aria_labelledby: "new-insight-heading",
            h1 { id: "new-insight-heading", tabindex: -1, "New Query" }
            label { r#for: "insight-prompt", "Insight prompt" }
            textarea {
                id: "insight-prompt",
                aria_label: "Insight prompt",
                placeholder: "Ask assistant to generate a report",
                rows: 4,
                value: prompt(),
                oninput: move |event| prompt.set(event.value()),
            }
            button {
                r#type: "button",
                disabled: true,
                title: "SQL generation is unavailable until a generation endpoint is configured",
                "Generate"
            }
            p { role: "note", "Automatic generation is not configured. Choose a template or write SQL directly." }
            h2 { "Start from a template" }
            div { class: "insight-templates",
                for template in TEMPLATES {
                    Link {
                        key: "{template.title}",
                        class: "insight-template",
                        to: NavigationTarget::Internal(super::editor::template_path(&project_id, &template)),
                        strong { "{template.title}" }
                        p { "{template.description}" }
                    }
                }
            }
            Link { to: NavigationTarget::Internal(super::editor::insights_path(&project_id)), "Write my own report with SQL" }
        }
        }
    }
}

#[component]
pub fn InsightsPlaceholder(project_id: String) -> Element {
    rsx! {
        section { class: "insights-placeholder", aria_labelledby: "insights-placeholder-heading",
            h1 { id: "insights-placeholder-heading", tabindex: -1, "Insights" }
            p { "Not available yet" }
            p { "Insights is on the map but not built yet." }
            Link { to: NavigationTarget::Internal(super::editor::insights_path(&project_id)), "Open the local Insights editor" }
        }
    }
}
