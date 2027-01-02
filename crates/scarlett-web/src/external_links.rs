pub(crate) fn configured_https(value: Option<&'static str>) -> Option<&'static str> {
    let url = value?.trim();
    let authority = url.strip_prefix("https://")?.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || authority.contains('@')
        || url.contains('\\')
        || url.chars().any(|character| character.is_whitespace() || character.is_control())
    {
        return None;
    }
    Some(url)
}
