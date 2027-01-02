fn normalize_segments(path: &str, sep: char, allow_above_root: bool) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for segment in path.split(sep) {
        match segment {
            "" | "." => {}
            ".." => {
                if matches!(stack.last(), Some(last) if *last != "..") {
                    stack.pop();
                } else if allow_above_root {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    let mut joined = String::with_capacity(path.len());
    for (index, segment) in stack.iter().enumerate() {
        if index > 0 {
            joined.push(sep);
        }
        joined.push_str(segment);
    }
    joined
}

pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut body = normalize_segments(path, '/', !absolute);
    if body.is_empty() {
        return if absolute {
            "/".to_owned()
        } else if trailing {
            "./".to_owned()
        } else {
            ".".to_owned()
        };
    }
    if trailing {
        body.push('/');
    }
    if absolute { format!("/{body}") } else { body }
}

pub fn resolve(base: &str, rel: &str, cwd: &str) -> String {
    let joined = if rel.starts_with('/') {
        rel.to_owned()
    } else if base.starts_with('/') {
        format!("{base}/{rel}")
    } else {
        format!("{cwd}/{base}/{rel}")
    };
    format!("/{}", normalize_segments(&joined, '/', false))
}

pub fn join(base: &str, child: &str) -> String {
    normalize(&format!("{base}/{child}"))
}

pub fn dirname(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_owned();
    }
    match trimmed.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(index) => match trimmed.get(..index) {
            Some(dir) => dir.to_owned(),
            None => ".".to_owned(),
        },
    }
}

pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(index) => match trimmed.get(index + 1..) {
            Some(base) => base,
            None => trimmed,
        },
        None => trimmed,
    }
}
