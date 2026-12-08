//! Port of `routedGitLabSourceIds` (`integrations/gitlab/routes.js`): the GitLab sources bound to
//! one factory project, limited to the sources intake has selected. Pinned source:
//! `dist/integrations/gitlab/routes.js` lines 204–216. See `rust/MAP.md`.

use factory_integration_core::Failure;

/// The GitLab section of the intake configuration.
pub struct GitLabSelection {
    pub enabled: bool,
    pub source_ids: Vec<String>,
}

/// A source bound to a factory project.
pub struct Binding {
    pub factory_project_id: String,
    pub source_id: String,
}

/// The intake reads the routing needs.
pub trait IntakeConfig {
    fn ensure_ready(&self) -> Result<(), Failure>;
    fn get_config(&self, org_id: &str) -> Result<GitLabSelection, Failure>;
    fn list_bindings(&self, org_id: &str) -> Result<Vec<Binding>, Failure>;
}

/// The selected GitLab sources bound to `factory_project_id`, each once, in binding order.
/// `None` when GitLab intake is disabled.
pub fn routed_source_ids(
    intake: &impl IntakeConfig,
    org_id: &str,
    factory_project_id: &str,
) -> Result<Option<Vec<String>>, Failure> {
    intake.ensure_ready()?;
    let selection = intake.get_config(org_id)?;
    if !selection.enabled {
        return Ok(None);
    }
    let mut routed: Vec<String> = Vec::new();
    for binding in intake.list_bindings(org_id)? {
        let selected = selection.source_ids.contains(&binding.source_id);
        let bound = binding.factory_project_id == factory_project_id;
        if bound && selected && !routed.contains(&binding.source_id) {
            routed.push(binding.source_id);
        }
    }
    Ok(Some(routed))
}
