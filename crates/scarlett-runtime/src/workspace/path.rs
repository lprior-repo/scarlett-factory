pub fn normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => match parts.last() {
                Some(last) if *last != ".." => {
                    parts.pop();
                }
                _ if !absolute => parts.push(".."),
                _ => {}
            },
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

pub fn join(segments: &[&str]) -> String {
    let joined = segments
        .iter()
        .filter(|segment| !segment.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        ".".to_owned()
    } else {
        normalize(&joined)
    }
}

pub fn resolve(segments: &[&str]) -> String {
    let start = segments
        .iter()
        .rposition(|segment| segment.starts_with('/'))
        .unwrap_or(0);
    let joined = segments[start..]
        .iter()
        .filter(|segment| !segment.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    normalize(&joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    // normalize

    #[test]
    fn normalize_collapses_dot_and_slashes() {
        assert_eq!(normalize("/a/./b//c"), "/a/b/c");
        assert_eq!(normalize("a//b"), "a/b");
        assert_eq!(normalize("./a"), "a");
    }

    #[test]
    fn normalize_resolves_parent_refs() {
        assert_eq!(normalize("/a/b/../c"), "/a/c");
        assert_eq!(normalize("a/b/.."), "a");
        assert_eq!(normalize("a/b/../../c"), "c");
    }

    #[test]
    fn absolute_path_never_escapes_root() {
        assert_eq!(normalize("/.."), "/");
        assert_eq!(normalize("/../../etc/passwd"), "/etc/passwd");
        assert_eq!(normalize("/a/../../../b"), "/b");
    }

    #[test]
    fn relative_path_keeps_leading_dotdot() {
        assert_eq!(normalize("../a"), "../a");
        assert_eq!(normalize("../../a"), "../../a");
        assert_eq!(normalize(".."), "..");
    }

    #[test]
    fn dotdot_after_named_component_stays_bounded() {
        assert_eq!(normalize("a/../.."), "..");
    }

    #[test]
    fn empty_and_root_inputs() {
        assert_eq!(normalize(""), ".");
        assert_eq!(normalize("/"), "/");
        assert_eq!(normalize("."), ".");
        assert_eq!(normalize("//"), "/");
    }

    #[test]
    fn trailing_slash_is_dropped() {
        assert_eq!(normalize("a/b/"), "a/b");
        assert_eq!(normalize("/a/"), "/a");
    }

    // join

    #[test]
    fn join_concatenates_and_normalizes() {
        assert_eq!(join(&["a", "b", "c"]), "a/b/c");
        assert_eq!(join(&["/base", "sub", "file.txt"]), "/base/sub/file.txt");
        assert_eq!(join(&["a", "../b"]), "b");
    }

    #[test]
    fn join_skips_empty_segments() {
        assert_eq!(join(&["", "a", "", "b"]), "a/b");
    }

    #[test]
    fn join_of_all_empty_segments_is_dot() {
        assert_eq!(join(&["", ""]), ".");
        assert_eq!(join(&[]), ".");
    }

    #[test]
    fn join_does_not_let_later_segments_escape_leading_root() {
        assert_eq!(join(&["/base", "..", "..", "etc"]), "/etc");
        assert_eq!(join(&["base", ".."]), ".");
    }

    // resolve

    #[test]
    fn resolve_uses_last_absolute_anchor() {
        assert_eq!(resolve(&["a", "/b", "c"]), "/b/c");
        assert_eq!(resolve(&["a", "b"]), "a/b");
        assert_eq!(resolve(&["/x", "a", "/y"]), "/y");
    }

    #[test]
    fn resolve_after_anchor_cannot_escape_via_dotdot_above_root() {
        assert_eq!(resolve(&["/base", "../../etc/passwd"]), "/etc/passwd");
        assert_eq!(resolve(&["/base", ".."]), "/");
    }

    #[test]
    fn resolve_without_absolute_segment_behaves_like_join() {
        assert_eq!(resolve(&["a", "b/c"]), "a/b/c");
        assert_eq!(resolve(&["../a"]), "../a");
    }
}
