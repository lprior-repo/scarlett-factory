use dioxus::prelude::*;

use crate::routes::Route;

#[derive(Clone, PartialEq)]
pub(crate) struct Pager {
    pub(crate) page: u32,
    pub(crate) has_next: bool,
    pub(crate) label: &'static str,
    pub(crate) target: Callback<u32, Route>,
}

#[component]
pub(crate) fn PagerNav(pager: Pager) -> Element {
    if pager.page == 0 && !pager.has_next {
        return rsx! {};
    }
    let next = pager.page.checked_add(1).filter(|_| pager.has_next);
    rsx! {
        nav { aria_label: pager.label,
            if let Some(previous) = pager.page.checked_sub(1) {
                Link { to: pager.target.call(previous), "Previous page" }
            }
            if let Some(next) = next {
                Link { to: pager.target.call(next), "Next page" }
            }
        }
    }
}

#[component]
pub(crate) fn DataTable(
    caption: &'static str,
    columns: Vec<&'static str>,
    #[props(default)] class: &'static str,
    pager: Option<Pager>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "{class}",
            table { class: "overview-table data-table",
                caption { "{caption}" }
                thead { tr {
                    for column in columns {
                        th { key: "{column}", scope: "col", "{column}" }
                    }
                } }
                tbody { {children} }
            }
            if let Some(pager) = pager {
                PagerNav { pager }
            }
        }
    }
}
