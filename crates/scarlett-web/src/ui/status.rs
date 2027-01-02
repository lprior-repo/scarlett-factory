use dioxus::prelude::*;

use super::Icon;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tone {
    Good,
    Warning,
}

impl Tone {
    const fn icon(self) -> Icon {
        match self {
            Self::Good => Icon::Done,
            Self::Warning => Icon::Warning,
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Warning => "warning",
        }
    }
}

#[component]
pub(crate) fn StatusBadge(tone: Tone, label: String) -> Element {
    rsx! {
        span { class: "status-badge", "data-tone": tone.key(),
            {tone.icon().draw()}
            "{label}"
        }
    }
}
