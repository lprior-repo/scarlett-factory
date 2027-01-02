use dioxus::prelude::*;

use super::clipboard;

const RENDER_STEP: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineRange {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl LineRange {
    pub(crate) fn single(line: usize) -> Self {
        Self {
            start: line,
            end: line,
        }
    }

    pub(crate) fn between(anchor: usize, line: usize) -> Self {
        Self {
            start: anchor.min(line),
            end: anchor.max(line),
        }
    }

    pub(crate) fn contains(self, line: usize) -> bool {
        (self.start..=self.end).contains(&line)
    }

    pub(crate) fn extended_to(self, line: usize) -> Self {
        Self::between(self.start, line)
    }
}

pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

#[derive(Clone, Copy, PartialEq)]
enum CopyState {
    Idle,
    Copied,
    Failed,
}

#[component]
fn CopyButton(text: String) -> Element {
    let mut state = use_signal(|| CopyState::Idle);
    rsx! {
        div { class: "view-code-tools",
            button {
                r#type: "button",
                class: "view-code-copy",
                onclick: move |_| {
                    let started = clipboard::start_write(&text);
                    spawn(async move {
                        let outcome = match started {
                            Ok(write) => clipboard::finish(write).await,
                            Err(error) => Err(error),
                        };
                        state.set(if outcome.is_ok() { CopyState::Copied } else { CopyState::Failed });
                    });
                },
                "Copy"
            }
            span { role: "status", class: "view-code-copy-status",
                match state() {
                    CopyState::Idle => "",
                    CopyState::Copied => "Copied",
                    CopyState::Failed => "Copy failed: clipboard unavailable",
                }
            }
        }
    }
}

fn code_line(
    number: usize,
    total: usize,
    line: &str,
    numbered: bool,
    selected: Option<LineRange>,
    onselect: Option<EventHandler<LineRange>>,
) -> Element {
    let is_selected = selected.is_some_and(|range| range.contains(number));
    let suffix = if number < total { "\n" } else { "" };
    rsx! {
        span {
            key: "{number}",
            class: if is_selected { "view-code-line is-selected" } else { "view-code-line" },
            "data-selected": is_selected.then_some("true"),
            if numbered {
                span {
                    class: "view-code-no",
                    "aria-hidden": "true",
                    "data-line": "{number}",
                    onclick: move |event| {
                        if let Some(handler) = onselect {
                            let range = match selected {
                                Some(current) if event.modifiers().shift() => current.extended_to(number),
                                _ => LineRange::single(number),
                            };
                            handler.call(range);
                        }
                    },
                }
            }
            "{line}{suffix}"
        }
    }
}

#[component]
pub(crate) fn CodeView(
    text: String,
    #[props(default)] label: Option<String>,
    #[props(default)] numbered: bool,
    #[props(default)] copy: bool,
    #[props(default)] selected: Option<LineRange>,
    #[props(default)] onselect: Option<EventHandler<LineRange>>,
) -> Element {
    let mut shown = use_signal(|| RENDER_STEP);
    let lines = split_lines(&text);
    let total = lines.len();
    let limit = shown().min(total);
    let class = if numbered {
        "view-code-pre is-numbered"
    } else {
        "view-code-pre"
    };
    rsx! {
        div { class: "view-code",
            if copy {
                CopyButton { text: text.as_str() }
            }
            pre { class, tabindex: "0", "aria-label": label.as_deref(),
                code {
                    for (index, line) in lines.iter().take(limit).enumerate() {
                        {code_line(index + 1, total, line, numbered, selected, onselect)}
                    }
                }
            }
            if limit < total {
                button {
                    r#type: "button",
                    class: "view-code-more",
                    onclick: move |_| shown.set(limit.saturating_add(RENDER_STEP)),
                    "Show {(total - limit).min(RENDER_STEP)} more lines ({total - limit} hidden)"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_newline_does_not_add_a_line() {
        assert_eq!(split_lines("a\nb\n"), ["a", "b"]);
        assert_eq!(split_lines("a\nb"), ["a", "b"]);
        assert_eq!(split_lines("a\n\n"), ["a", ""]);
        assert_eq!(split_lines(""), [""]);
    }

    #[test]
    fn ranges_normalise_direction_and_extend_from_the_anchor() {
        let range = LineRange::between(9, 4);
        assert_eq!((range.start, range.end), (4, 9));
        assert!(range.contains(4) && range.contains(9) && !range.contains(10));
        let extended = LineRange::single(5).extended_to(2);
        assert_eq!((extended.start, extended.end), (2, 5));
    }
}
