use crate::agents::js_text::js_trim;

pub trait Slugged {
    fn slug(&self) -> &str;
}

pub fn find_environment_repository<'a, T: Slugged>(
    repositories: &'a [T],
    slug: &str,
) -> Option<&'a T> {
    let wanted = js_trim(slug).to_lowercase();
    repositories
        .iter()
        .find(|candidate| candidate.slug().to_lowercase() == wanted)
}

pub fn environment_slugs<T: Slugged>(repositories: &[T]) -> Vec<String> {
    repositories.iter().map(|r| r.slug().to_owned()).collect()
}

pub fn outside_environment_message(requested: &str, repositories: &[String]) -> String {
    format!(
        "Repository '{requested}' is not in this Factory's environment. Valid repositories: {}.",
        repositories.join(", ")
    )
}
