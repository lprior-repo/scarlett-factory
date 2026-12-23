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
            break;
        };
        if value.is_empty() {
            break;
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
