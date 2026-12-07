//! Python-style `repr` of strings and lists, so report text matches the original scripts.

/// Python list-of-str repr: `['a', 'b']`.
pub fn list_repr(items: &[String]) -> String {
    let parts: Vec<String> = items.iter().map(|i| format!("'{i}'")).collect();
    format!("[{}]", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_repr_matches_python_quoting() {
        assert_eq!(list_repr(&[]), "[]");
        assert_eq!(list_repr(&["a".into(), "b".into()]), "['a', 'b']");
    }
}
