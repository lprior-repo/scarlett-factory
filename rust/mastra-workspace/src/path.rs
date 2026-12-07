//! POSIX path helpers matching Node's `path.normalize` and `path.join` for the
//! absolute and relative paths the sandbox code builds.

/// Collapse repeated separators and `.`/`..` segments, as `path.normalize` does.
///
/// An absolute path never climbs above `/`; a relative path keeps leading `..`.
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

/// Node's `path.join`: concatenate the non-empty segments with `/`, then normalize.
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

/// Node's `path.resolve` for a list whose first absolute segment anchors the result:
/// the last absolute segment wins (it resets the path), later segments are joined
/// onto it, and the result is normalized without a trailing separator.
///
/// Callers pass an absolute root first; relative-only input is joined onto `/`.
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
