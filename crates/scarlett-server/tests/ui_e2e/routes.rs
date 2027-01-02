use std::collections::BTreeSet;

use crate::kit::{testid, World, GHOST};
use crate::route_table::VARIANTS;

const ROUTES_SOURCE: &str = include_str!("../../../scarlett-web/src/routes.rs");
const NOT_ENTITY: [&str; 5] = ["project_id", "board_id", "phase_key", "section", "tab"];
const DEFAULTS: [(&str, &str); 4] = [
    ("board_id", "work"),
    ("phase_key", "intake"),
    ("section", "general"),
    ("tab", "overview"),
];

#[derive(Debug, Clone)]
pub struct Def {
    pub variant: String,
    pub pattern: String,
}

pub fn parse(source: &str) -> Vec<Def> {
    let mut out = Vec::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("#[route(\"") else {
            continue;
        };
        let Some(pattern) = rest.split('"').next() else {
            continue;
        };
        for next in lines.by_ref() {
            let next = next.trim();
            if next.starts_with("#[") || next.is_empty() {
                continue;
            }
            let variant: String = next
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            out.push(Def {
                variant,
                pattern: pattern.to_owned(),
            });
            break;
        }
    }
    out
}

pub fn coverage_gaps() -> Vec<String> {
    let defined: BTreeSet<String> = parse(ROUTES_SOURCE)
        .into_iter()
        .map(|d| d.variant)
        .collect();
    let cased: BTreeSet<String> = VARIANTS.iter().map(|v| (*v).to_owned()).collect();
    let mut gaps = Vec::new();
    for missing in defined.difference(&cased) {
        gaps.push(format!(
            "Route::{missing} has no browser case in tests/ui_e2e/route_table.rs"
        ));
    }
    for stale in cased.difference(&defined) {
        gaps.push(format!(
            "route_table.rs lists {stale}, which is not in the Route enum"
        ));
    }
    gaps
}

fn override_pattern(variant: &str) -> Option<&'static str> {
    Some(match variant {
        "Settings" => "/factories/:project_id/settings/variables",
        "CreateAgent" => "/cms/agents/create?project={project_id}",
        "EditAgent" => "/cms/agents/:agent_id/edit?project={project_id}",
        "SettingsVariablesEdit" => "/factories/:project_id/settings/variables/:variable_name/edit",
        "S19EditAgent" => "/agent-builder/agents/:agent_id/edit",
        "S19ViewAgent" => "/agent-builder/agents/:agent_id/view",
        "AutomationEdit" => "/factories/:project_id/automations/:automation_id/edit",
        "AutomationDetail" => "/factories/:project_id/automations/:automation_id",
        "S19EditSkill" => "/agent-builder/skills/:skill_id/edit",
        "S19ViewSkill" => "/agent-builder/skills/:skill_id/view",
        "PlaygroundAgents" => "/agents?project={project_id}",
        "AgentIndex" => "/agents/:agent_id?project={project_id}",
        "AgentPage" => "/agents/:agent_id/settings?project={project_id}",
        "AgentConversation" => "/agents/:agent_id/threads/:playground_thread?project={project_id}",
        "SharedResources" => "/shared?project={project_id}",
        "SharedInstructions" => "/shared/instruction-blocks?project={project_id}",
        "SharedMemory" => "/shared/memory?project={project_id}",
        "Logs" => "/logs?project={project_id}",
        "RunReport" => "/factories/:project_id/runs/:report_run/report",
        "RunSource" => "/factories/:project_id/runs/:report_run/source",
        "NotFound" => "/no/such/page/anywhere",
        _ => return None,
    })
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    Full,
    EmptyPlain,
    EmptyEntity,
    NotFoundPage,
}

pub enum Target {
    Visit(String, Kind),
    Skip(String),
}

pub fn resolve(world: &World, def: &Def, empty: bool) -> Target {
    if def.variant == "NotFound" {
        return Target::Visit("/no/such/page/anywhere".into(), Kind::NotFoundPage);
    }
    let pattern = override_pattern(&def.variant).unwrap_or(&def.pattern);
    let (path, query) = pattern
        .split_once('?')
        .map_or((pattern, None), |(p, q)| (p, Some(q)));
    let path = path.split('#').next().unwrap_or(path);
    let project = if empty { world.empty } else { world.project }.to_string();
    let mut entity = false;
    let mut out = String::new();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        out.push('/');
        let Some(param) = segment.strip_prefix(':') else {
            out.push_str(segment);
            continue;
        };
        if param.starts_with("..") {
            return Target::Skip(format!(
                "{} has a catch-all segment with no case",
                def.variant
            ));
        }
        let default = DEFAULTS
            .iter()
            .find(|(k, _)| *k == param)
            .map(|(_, v)| (*v).to_owned());
        let value = if param == "project_id" {
            project.clone()
        } else if let Some(value) = default {
            value
        } else if empty {
            GHOST.to_owned()
        } else if let Some(value) = world.ids.get(param) {
            value.clone()
        } else {
            return Target::Skip(format!("{} needs a seeded `{param}`", def.variant));
        };
        entity |= !NOT_ENTITY.contains(&param);
        out.push_str(&value);
    }
    if out.is_empty() {
        out.push('/');
    }
    if let Some(query) = query.filter(|q| q.contains('{')) {
        out.push('?');
        out.push_str(&query.replace("{project_id}", &project));
    }
    let kind = match (empty, entity) {
        (false, _) => Kind::Full,
        (true, false) => Kind::EmptyPlain,
        (true, true) => Kind::EmptyEntity,
    };
    Target::Visit(out, kind)
}

pub async fn check_once(
    world: &World,
    path: &str,
    kind: &Kind,
    variant: &str,
    empty: bool,
    reload: bool,
) -> anyhow::Result<()> {
    let ui = &world.ui;
    ui.allow_failed_request_with_status(
        "/api/",
        if *kind == Kind::EmptyEntity { 404 } else { 999 },
    );
    if reload {
        world.reload().await?;
    } else {
        world.goto(path).await?;
    }
    world.settled().await?;
    if !empty {
        if let Some((heading, caption)) = match variant {
            "PlaygroundAgents" => Some(("h1", "Agents")),
            "AgentIndex" => Some(("h2", "Overview")),
            "AgentPage" => Some(("h2", "Agent settings")),
            "AgentConversation" => Some(("h1", "Route coverage conversation")),
            "SharedResources" => Some(("h1", "Shared resources")),
            "SharedInstructions" => Some(("h1", "Instruction blocks")),
            "SharedMemory" => Some(("h1", "Memory")),
            "Logs" => Some(("h1", "Logs")),
            "FactoryKnowledgeExplorer" => Some(("h1", "Knowledge")),
            "RunSource" => Some(("h1", "Run source")),
            _ => None,
        } {
            world.find(&format!("//{heading}[normalize-space(.)='{caption}']")).await?;
        }
        match variant {
            "RunReport" => { world.find("//h1[starts-with(normalize-space(.), 'Report: ')]").await?; }
            "RunSource" => { world.find("//pre/code[contains(., 'name: route-coverage')]").await?; }
            "AgentIndex" | "AgentPage" => { world.find("//h1[normalize-space(.)='E2E Agent']").await?; }
            "AgentConversation" => { world.find("//textarea[@id='live-chat-prompt']").await?; }
            _ => {}
        }
    }
    let text = world.body_text().await?.to_lowercase();
    let not_found_page = text.contains("does not match any scarlett page");
    if *kind == Kind::NotFoundPage {
        anyhow::ensure!(
            not_found_page,
            "an unknown address must show the not-found page"
        );
        return Ok(());
    }
    anyhow::ensure!(!not_found_page, "{path} shows the not-found page");
    anyhow::ensure!(
        world.count(&testid("error-page")).await? == 0,
        "{path} shows the error page"
    );
    if *kind != Kind::EmptyEntity {
        anyhow::ensure!(!text.contains("not found"), "{path} shows 'not found'");
        let bad: Vec<String> = world
            .since(0)
            .await?
            .iter()
            .filter(|r| r.is_api() && r.is_bad())
            .map(|r| r.describe())
            .collect();
        anyhow::ensure!(bad.is_empty(), "{path} has failed requests: {bad:?}");
    }
    ui.assert_no_browser_exceptions()
        .await
        .map_err(|e| anyhow::anyhow!("{path}: {e:#}"))?;
    Ok(())
}

#[derive(Default)]
pub struct Report {
    pub passed: Vec<String>,
    pub failed: Vec<String>,
    pub skipped: Vec<String>,
}

pub async fn run_all(world: &World) -> Report {
    let defs = parse(ROUTES_SOURCE);
    let mut report = Report::default();
    for empty in [false, true] {
        let mode = if empty { "empty" } else { "project" };
        for def in &defs {
            let label = format!("{mode}/{}", def.variant);
            match resolve(world, def, empty) {
                Target::Skip(reason) => report.skipped.push(format!("{label}: {reason}")),
                Target::Visit(path, kind) => {
                    let mut failure = None;
                    for reload in [false, true] {
                        if let Err(error) = check_once(world, &path, &kind, &def.variant, empty, reload).await {
                            failure = Some(format!(
                                "{label} {path} ({}): {error:#}",
                                if reload { "after reload" } else { "direct" }
                            ));
                            break;
                        }
                        if !reload {
                            let name = format!("{mode}-{}", def.variant);
                            if let Err(error) =
                                world.shot(&name.chars().take(64).collect::<String>()).await
                            {
                                failure = Some(format!("{label}: screenshot failed: {error:#}"));
                                break;
                            }
                        }
                    }
                    match failure {
                        Some(message) => report.failed.push(message),
                        None => report.passed.push(label),
                    }
                }
            }
        }
    }
    report
}
