use dioxus::prelude::*;

#[component]
pub(crate) fn FilterBar(
    label: &'static str,
    #[props(default)] class: &'static str,
    onsubmit: EventHandler<FormEvent>,
    children: Element,
) -> Element {
    rsx! {
        form {
            class: "filter-bar {class}",
            role: "search",
            aria_label: label,
            onsubmit: move |event| onsubmit.call(event),
            {children}
        }
    }
}
