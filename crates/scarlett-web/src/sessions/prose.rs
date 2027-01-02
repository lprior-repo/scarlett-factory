use dioxus::prelude::*;

// Keep model output as text nodes. Neither HTML nor remote images are active.
fn inline(mut text: &str) -> Element {
    let mut spans = Vec::new();
    let mut offset = 0;
    while let Some(index) = text[offset..].find(['`', '*']) {
        let start = offset + index;
        let tail = &text[start..];
        let marker = if tail.starts_with('`') {
            "`"
        } else if tail.starts_with("**") {
            "**"
        } else {
            offset = start + 1;
            continue;
        };
        let Some((value, rest)) = tail[marker.len()..].split_once(marker) else {
            offset = start + marker.len();
            continue;
        };
        if value.is_empty() {
            // Treat both adjacent delimiters as literal text.
            offset = start + marker.len() * 2;
            continue;
        }
        let prefix = &text[..start];
        spans.push(rsx! {
            "{prefix}"
            if marker == "`" { code { "{value}" } } else { strong { "{value}" } }
        });
        text = rest;
        offset = 0;
    }
    rsx! { {spans.into_iter()} "{text}" }
}

pub(super) fn body(text: &str) -> Element {
    let mut lines = text.lines().peekable();
    let mut blocks = Vec::new();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        blocks.push(if line.starts_with("```") {
            let mut code = String::new();
            for next in lines.by_ref() {
                if next.trim_end() == "```" {
                    break;
                }
                code.push_str(next);
                code.push('\n');
            }
            rsx! { pre { code { "{code}" } } }
        } else if let Some(title) = line.strip_prefix("# ") {
            rsx! { h3 { {inline(title)} } }
        } else if let Some(title) = line
            .strip_prefix("## ")
            .or_else(|| line.strip_prefix("### "))
        {
            rsx! { h4 { {inline(title)} } }
        } else if let Some(first) = line.strip_prefix("- ") {
            let mut items = vec![rsx! { li { {inline(first)} } }];
            while let Some(item) = lines.next_if(|s| s.starts_with("- ")) {
                items.push(rsx! { li { {inline(&item[2..])} } });
            }
            rsx! { ul { {items.into_iter()} } }
        } else {
            rsx! { p { {inline(line)} } }
        });
    }
    rsx! { div { class: "prose", {blocks.into_iter()} } }
}

pub(super) fn message(text: &str) -> Element {
    if text.len() > 1600
        && let Some((heading, rest)) = text.strip_prefix("# ").and_then(|s| s.split_once('\n'))
        && !heading.trim().is_empty()
        && heading.len() <= 120
    {
        return rsx! {
            details { class: "message-text brief",
                summary { {inline(heading)} span { "Full message" } }
                {body(rest)}
            }
        };
    }
    rsx! { div { class: "message-text", {body(text)} } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus::core::{DynamicNode, NoOpMutations, TemplateNode};

    fn rendered(component: fn() -> Element) -> (usize, usize, String) {
        let mut dom = VirtualDom::new(component);
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut pending = root
            .template
            .roots
            .iter()
            .rev()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let (mut code, mut strong) = (0, 0);
        let mut text = String::new();
        while let Some((vnode, node)) = pending.pop() {
            match node {
                TemplateNode::Text { text: value } => text.push_str(value),
                TemplateNode::Element { tag, children, .. } => {
                    code += usize::from(*tag == "code");
                    strong += usize::from(*tag == "strong");
                    pending.extend(children.iter().rev().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push_str(&value.value),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        pending.extend(fragment.iter().rev().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .rev()
                                .map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(scope) = component.mounted_scope(*id, vnode, &dom) {
                            let child = scope.root_node();
                            pending.extend(
                                child.template.roots.iter().rev().map(|node| (child, node)),
                            );
                        }
                    }
                },
            }
        }
        (code, strong, text)
    }

    #[test]
    fn unclosed_code_preserves_later_bold() {
        fn sample() -> Element {
            body("Use `unclosed and **bold**")
        }
        assert_eq!(rendered(sample), (0, 1, "Use `unclosed and bold".into()));
    }

    #[test]
    fn unclosed_bold_preserves_later_code() {
        fn sample() -> Element {
            body("Keep **unclosed and `code`")
        }
        assert_eq!(rendered(sample), (1, 0, "Keep **unclosed and code".into()));
    }

    #[test]
    fn empty_code_preserves_later_code() {
        fn sample() -> Element {
            body("Empty `` then `ok`")
        }
        assert_eq!(rendered(sample), (1, 0, "Empty `` then ok".into()));
    }

    #[test]
    fn empty_bold_preserves_later_bold() {
        fn sample() -> Element {
            body("Empty **** then **bold**")
        }
        assert_eq!(rendered(sample), (0, 1, "Empty **** then bold".into()));
    }

    #[test]
    fn ordinary_markers_and_unicode_are_unchanged() {
        fn sample() -> Element {
            body("Élan **bold** and `code` *literal")
        }
        assert_eq!(
            rendered(sample),
            (1, 1, "Élan bold and code *literal".into())
        );
    }
}
