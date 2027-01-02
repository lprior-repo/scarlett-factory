use serde::Deserialize;
use serde_json::Value;

pub const SKILLS_SH_MIN_QUERY_LENGTH: usize = 2;
pub const REGISTRY_PAGE_SIZE: u32 = 10;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct InstalledSkill {
    pub name: String,
    pub description: String,
    pub path: String,
    pub metadata: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceSkills {
    pub skills: Vec<InstalledSkill>,
    pub is_skills_configured: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct RegistrySkill {
    pub id: String,
    pub name: String,
    pub installs: f64,
    pub top_source: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct RegistrySkills {
    pub skills: Vec<RegistrySkill>,
    pub count: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkillSource {
    pub owner: String,
    pub repo: String,
    pub skill_name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct SkillInstallResult {
    pub success: bool,
    pub skill_name: String,
    pub installed_path: Option<String>,
    pub files_written: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct SkillUpdate {
    pub skill_name: String,
    pub success: bool,
    pub files_written: Option<u64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct SkillUpdates {
    pub updated: Vec<SkillUpdate>,
}

pub fn searches_registry(query: &str) -> bool {
    query.trim().chars().count() >= SKILLS_SH_MIN_QUERY_LENGTH
}

pub fn parse_skill_source(top_source: &str, skill_name: Option<&str>) -> Option<SkillSource> {
    if top_source.chars().any(char::is_control) {
        return None;
    }
    let source = top_source.trim();
    let clean = source
        .strip_prefix("https://")
        .or_else(|| source.strip_prefix("http://"))
        .unwrap_or(source);
    let clean = clean.strip_prefix("github.com/").unwrap_or(clean);
    let clean = clean.strip_suffix('/').unwrap_or(clean);
    let parts = clean.split('/').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|part| !valid_source_part(part)) {
        return None;
    }
    let name = parts.get(2).copied().or(skill_name)?;
    if name.chars().any(char::is_control) {
        return None;
    }
    let name = name.trim();
    if !valid_source_part(name) {
        return None;
    }
    Some(SkillSource {
        owner: parts[0].to_owned(),
        repo: parts[1].to_owned(),
        skill_name: name.to_owned(),
    })
}

fn valid_source_part(part: &str) -> bool {
    !part.is_empty()
        && part != ".."
        && part.trim() == part
        && !part
            .chars()
            .any(|character| character == '\\' || character.is_control())
}

pub fn skill_repository(skill: &RegistrySkill) -> Option<SkillSource> {
    parse_skill_source(&skill.top_source, Some(&skill.name))
}

pub fn registry_source_error(top_source: &str, skill_name: Option<&str>) -> Option<&'static str> {
    if parse_skill_source(top_source, skill_name).is_some() {
        return None;
    }
    Some(
        "Invalid skills.sh source. Use owner/repo or owner/repo/skill with no empty parts, '..', backslashes, or control characters.",
    )
}

pub fn skill_key(skill: &RegistrySkill) -> String {
    format!("{}/{}", skill.top_source, skill.name)
}

pub fn installed_skill_id(skill: &RegistrySkill) -> Option<String> {
    skill_repository(skill).map(|source| format!("{}/{}/{}", source.owner, source.repo, skill.name))
}

pub fn skills_sh_url(skill: &RegistrySkill) -> Option<String> {
    skill_repository(skill).map(|source| {
        format!(
            "https://skills.sh/{}/{}/{}",
            source.owner, source.repo, skill.name
        )
    })
}

pub fn installed_source_id(skill: &InstalledSkill) -> Option<String> {
    let metadata = skill.metadata.as_ref()?;
    let owner = metadata.get("owner").and_then(Value::as_str)?;
    let repo = metadata.get("repo").and_then(Value::as_str)?;
    Some(format!("{owner}/{repo}/{}", skill.name))
}

pub fn is_installed(skill: &RegistrySkill, installed: &[InstalledSkill]) -> bool {
    let id = installed_skill_id(skill);
    installed.iter().any(|item| {
        item.name == skill.name
            || id
                .as_ref()
                .is_some_and(|id| installed_source_id(item).as_ref() == Some(id))
    })
}

pub fn format_installs(installs: f64) -> String {
    if !installs.is_finite() || installs <= 0.0 {
        return "0".to_owned();
    }
    let value = installs.floor() as u64;
    let digits = value.to_string();
    let mut output = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            output.push(',');
        }
        output.push(character);
    }
    output
}

pub fn skill_directory_name(path: &str) -> Option<&str> {
    let rest = path.trim_matches('/').strip_prefix(".agents/skills/")?;
    if rest.is_empty() || rest.contains('/') {
        None
    } else {
        Some(rest)
    }
}

pub fn update_summary(updates: &SkillUpdates) -> (usize, Vec<String>) {
    let succeeded = updates.updated.iter().filter(|item| item.success).count();
    let failed = updates
        .updated
        .iter()
        .filter(|item| !item.success)
        .map(|item| item.skill_name.clone())
        .collect();
    (succeeded, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(source: &str, name: &str) -> RegistrySkill {
        RegistrySkill {
            id: name.to_owned(),
            name: name.to_owned(),
            installs: 0.0,
            top_source: source.to_owned(),
        }
    }

    #[test]
    fn source_without_path_uses_the_skill_name() {
        let source = parse_skill_source("vercel-labs/agent-skills", Some("web-design"));
        assert_eq!(
            source,
            Some(SkillSource {
                owner: "vercel-labs".into(),
                repo: "agent-skills".into(),
                skill_name: "web-design".into(),
            })
        );
    }

    #[test]
    fn source_with_url_prefix_uses_the_registry_slug() {
        let source = parse_skill_source(
            "https://github.com/anthropics/skills/frontend-design/",
            Some("ignored"),
        );
        assert_eq!(
            source.map(|source| source.skill_name),
            Some("frontend-design".into())
        );
        assert_eq!(
            parse_skill_source("github.com/anthropics/skills", None),
            None
        );
        assert_eq!(parse_skill_source("anthropics", Some("x")), None);
    }

    #[test]
    fn registry_sources_allow_dots_but_reject_malformed_identifiers() {
        assert_eq!(
            parse_skill_source("acme/skills.v2/pdf.tools", Some("ignored"))
                .map(|source| source.skill_name),
            Some("pdf.tools".into())
        );
        for source in [
            "acme/skills/pdf/extra",
            "acme//pdf",
            "/acme/skills",
            "acme/skills/..",
            "acme/skills//",
            "acme/skills/pdf\\other",
            "acme/skills/pdf\n",
        ] {
            assert_eq!(parse_skill_source(source, Some("pdf")), None, "{source:?}");
            assert!(registry_source_error(source, Some("pdf")).is_some());
        }
    }

    #[test]
    fn registry_search_needs_two_characters() {
        assert!(!searches_registry(" a "));
        assert!(searches_registry(" ab "));
    }

    #[test]
    fn install_counts_use_grouped_digits() {
        assert_eq!(format_installs(1234567.0), "1,234,567");
        assert_eq!(format_installs(999.0), "999");
        assert_eq!(format_installs(-1.0), "0");
    }

    #[test]
    fn only_direct_skill_directories_are_removable_skills() {
        assert_eq!(skill_directory_name(".agents/skills/pdf"), Some("pdf"));
        assert_eq!(skill_directory_name("/.agents/skills/pdf/"), Some("pdf"));
        assert_eq!(skill_directory_name(".agents/skills/a/b"), None);
        assert_eq!(skill_directory_name("docs/pdf"), None);
    }

    #[test]
    fn installed_detection_matches_names_and_registry_metadata() {
        let registry = skill("acme/skills", "pdf");
        let by_name = InstalledSkill {
            name: "pdf".into(),
            ..InstalledSkill::default()
        };
        assert!(is_installed(&registry, std::slice::from_ref(&by_name)));
        let by_metadata = InstalledSkill {
            name: "pdf".into(),
            metadata: Some(serde_json::json!({"owner": "acme", "repo": "skills"})),
            ..InstalledSkill::default()
        };
        assert!(is_installed(&registry, std::slice::from_ref(&by_metadata)));
        assert!(!is_installed(&registry, &[]));
        assert_eq!(
            installed_source_id(&by_metadata),
            Some("acme/skills/pdf".to_owned())
        );
        assert!(is_installed(
            &skill("other/skills", "pdf"),
            std::slice::from_ref(&by_metadata)
        ));
    }

    #[test]
    fn update_summary_separates_failures() {
        let updates = SkillUpdates {
            updated: vec![
                SkillUpdate {
                    skill_name: "a".into(),
                    success: true,
                    ..SkillUpdate::default()
                },
                SkillUpdate {
                    skill_name: "b".into(),
                    success: false,
                    ..SkillUpdate::default()
                },
            ],
        };
        assert_eq!(update_summary(&updates), (1, vec!["b".to_owned()]));
    }
}
