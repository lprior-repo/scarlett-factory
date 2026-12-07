//! Port of the pure parts of `session/environment-repositories.js`: finding an environment
//! repository by slug and the refusal naming the valid slugs.

use crate::js_text::js_trim;

/// The slug of an environment repository, as listed to the agent.
pub trait Slugged {
    fn slug(&self) -> &str;
}

/// The first environment repository whose slug equals `slug` ignoring case; the wanted slug is
/// trimmed first.
pub fn find_environment_repository<'a, T: Slugged>(
    repositories: &'a [T],
    slug: &str,
) -> Option<&'a T> {
    let wanted = js_trim(slug).to_lowercase();
    repositories
        .iter()
        .find(|candidate| candidate.slug().to_lowercase() == wanted)
}

/// The slugs of the environment, in order.
pub fn environment_slugs<T: Slugged>(repositories: &[T]) -> Vec<String> {
    repositories.iter().map(|r| r.slug().to_owned()).collect()
}

/// The refusal for a `repository` argument outside the environment.
pub fn outside_environment_message(requested: &str, repositories: &[String]) -> String {
    format!(
        "Repository '{requested}' is not in this Factory's environment. Valid repositories: {}.",
        repositories.join(", ")
    )
}
