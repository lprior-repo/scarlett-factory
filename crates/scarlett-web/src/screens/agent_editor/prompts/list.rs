use std::rc::Rc;

use dioxus::prelude::*;
use js_sys::Date;
use wasm_bindgen::JsCast;

use super::{
    address,
    api::{Client, Failure},
    model::{Direction, PER_PAGE, PromptBlock, PromptPage},
    query::use_query,
    search::{PageItem, matches, page_items, truncate},
    shortcut::{Ancestor, Press, Shortcut, Step, page_shortcut},
    widgets::{
        LoadFailure, Problem, Skeleton, StaleNotice, Toasts, active_element, focus_id,
        use_window_event,
    },
};
use crate::{
    dates::updated_time,
    ui::{Button, Icon},
};

const ROW: &str = "prompt-row-";
const DOCUMENTATION: Option<&str> = option_env!("SCARLETT_DOCUMENTATION_URL");

fn ancestors(event: &web_sys::KeyboardEvent) -> impl Iterator<Item = Ancestor> + use<> {
    let target = event
        .target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok());
    std::iter::successors(target, |element| element.parent_element()).map(|element| Ancestor {
        tag: element.tag_name(),
        role: element.get_attribute("role"),
        editable: element.get_attribute("contenteditable"),
    })
}

fn is_row_focused() -> bool {
    active_element().is_some_and(|element| element.id().starts_with(ROW))
}

fn hides_loaded_blocks(error: &Failure) -> bool {
    matches!(error.status(), Some(401 | 403))
}

#[component]
pub(super) fn PromptList(project_id: String, direction: Option<Direction>) -> Element {
    let client = Client::browser(&project_id);
    let search = use_signal(String::new);
    let mut page = use_signal(|| 0usize);
    let mut active = use_signal(|| 0usize);
    let blocks = use_query((page(), direction, search.read().clone()), true, {
        let client = client.clone();
        move |(page, direction, search)| {
            let client = client.clone();
            async move {
                if search.trim().is_empty() {
                    client.blocks(page, direction).await
                } else {
                    client.all_blocks(direction).await
                }
            }
        }
    });
    let cms = use_query((), false, move |()| {
        let client = client.clone();
        async move { client.cms_enabled().await }
    });
    let can_create = cms.data().is_some_and(|enabled| *enabled);
    let (data, error) = (blocks.data(), blocks.error());
    let failed = error
        .clone()
        .filter(|error| data.is_none() || hides_loaded_blocks(error));
    let rows = data
        .as_ref()
        .map_or(0, |data| visible(data, &search.read()).count());
    let create = address::create(&project_id);
    let navigator = use_navigator();
    let shortcut_target = create.clone();
    let is_failed = failed.is_some();
    use_window_event("keydown", move |event: web_sys::KeyboardEvent| {
        let key = event.key();
        let press = Press {
            key: &key,
            modified: event.ctrl_key() || event.meta_key() || event.alt_key() || event.shift_key(),
            composing: event.is_composing(),
            handled: event.default_prevented(),
            repeated: event.repeat(),
        };
        match page_shortcut(press, ancestors(&event)) {
            Some(Shortcut::Create) if can_create && !is_failed => {
                event.prevent_default();
                navigator.push(shortcut_target.clone());
            }
            Some(Shortcut::Row(step)) if !is_failed => {
                let current = *active.peek();
                if let Some(next) = step.target(current, rows, is_row_focused()) {
                    event.prevent_default();
                    active.set(next);
                    focus_id(&format!("{ROW}{next}"));
                }
            }
            _ => {}
        }
    });
    let refresh = blocks.refresher();
    let query = search.read();
    let is_empty = empty_collection(page(), &query, data.as_deref());
    let shows_tools = !is_failed && (!is_empty || !query.trim().is_empty());
    rsx! {
        main { class: "prompt-page", "data-testid": "prompts-page",
            header { class: "prompt-header",
                h1 { "Prompts" }
                if shows_tools && can_create {
                    Link { to: create.clone(), class: "action primary", title: "Create a prompt (C)", "aria-keyshortcuts": "C",
                        {Icon::Add.draw()} "New prompt"
                    }
                }
            }
            if shows_tools {
                SearchBox { search, onsearch: move |()| { page.set(0); active.set(0); } }
            }
            if let Some(error) = failed {
                LoadFailure { title: "Failed to load prompt blocks", error, refresh }
            } else if is_empty {
                NoPrompts { can_create, create }
            } else if let Some(data) = data {
                if let Some(error) = error {
                    StaleNotice { error, refresh }
                }
                Blocks {
                    project_id, data, search, direction, page, active,
                    is_previous: blocks.shows_previous(),
                }
            } else {
                Skeleton { label: "Loading prompt blocks", rows: 8 }
            }
            Toasts {}
        }
    }
}

pub(super) fn empty_collection(page: usize, query: &str, data: Option<&PromptPage>) -> bool {
    page == 0 && query.trim().is_empty() && data.is_some_and(|data| data.prompt_blocks.is_empty())
}

fn visible<'a>(data: &'a PromptPage, search: &'a str) -> impl Iterator<Item = &'a PromptBlock> {
    data.prompt_blocks.iter().filter(move |block| {
        matches(
            search,
            &block.source.name,
            block.source.description.as_deref(),
        )
    })
}

#[component]
fn SearchBox(search: Signal<String>, onsearch: EventHandler<()>) -> Element {
    let mut change = move |value: String| {
        search.set(value);
        onsearch.call(());
    };
    rsx! {
        div { class: "search-field prompt-search", role: "search",
            button { class: "prompt-search-icon", r#type: "button", tabindex: "-1", "aria-hidden": "true", onclick: move |_| { focus_id("prompt-search"); }, {Icon::Search.draw()} }
            input {
                id: "prompt-search", r#type: "search", aria_label: "Search prompts", placeholder: "Search by name or description", autocomplete: "off",
                value: search(),
                oninput: move |event| change(event.value()),
                onkeydown: move |event| {
                    if event.key() == Key::Escape && !search.peek().is_empty() {
                        event.prevent_default();
                        change(String::new());
                    }
                },
            }
        }
    }
}

#[component]
fn NoPrompts(can_create: bool, create: String) -> Element {
    rsx! {
        Problem {
            title: "No Prompts yet",
            detail: if can_create {
                "Create a reusable prompt block and reference it in your agent instructions."
            } else {
                "There are no prompt blocks yet. Prompt blocks are reusable content that can be referenced in your agent instructions."
            },
            if can_create || crate::external_links::configured_https(DOCUMENTATION).is_some() {
                div { class: "actions",
                    if can_create {
                        Link { to: create, class: "action primary", "aria-keyshortcuts": "C", {Icon::Add.draw()} "Create prompt" }
                    }
                    if let Some(href) = crate::external_links::configured_https(DOCUMENTATION) {
                        a { class: "action", href, target: "_blank", rel: "noopener noreferrer", {Icon::Book.draw()} "Prompts documentation" }
                    }
                }
            }
        }
    }
}

#[component]
fn Blocks(
    project_id: String,
    data: Rc<PromptPage>,
    search: Signal<String>,
    direction: Option<Direction>,
    page: Signal<usize>,
    active: Signal<usize>,
    is_previous: bool,
) -> Element {
    let query = search.read();
    let rows: Vec<&PromptBlock> = visible(&data, &query).collect();
    let current = active().min(rows.len().saturating_sub(1));
    let count = rows.len();
    let now = Date::new_0();
    let next = Direction::toggled(direction);
    let (shown, order) = match direction {
        None => ("not sorted", "none"),
        Some(Direction::Asc) => ("sorted ascending", "ascending"),
        Some(Direction::Desc) => ("sorted descending", "descending"),
    };
    let next_order = match next {
        Direction::Asc => "ascending",
        Direction::Desc => "descending",
    };
    let sorted = address::list(&project_id, Some(next));
    let navigator = use_navigator();
    let pages = if query.trim().is_empty() {
        data.total.div_ceil(PER_PAGE)
    } else {
        1
    };
    rsx! {
        div { class: "prompt-table-frame", aria_busy: is_previous.to_string(),
            table { class: "prompt-table", aria_label: "Prompts",
                thead {
                    tr {
                        th { scope: "col", "Name" }
                        th { scope: "col", "Description" }
                        th { scope: "col", "Has Draft" }
                        th { scope: "col", "Is Published" }
                        th { scope: "col", aria_sort: order,
                            button {
                                r#type: "button", class: "prompt-sort", aria_label: "Updated, {shown}, sort {next_order}",
                                onclick: move |_| {
                                    page.set(0);
                                    active.set(0);
                                    navigator.push(sorted.clone());
                                },
                                "Updated"
                                span { "aria-hidden": "true",
                                    match direction { None => "↕", Some(Direction::Asc) => "↑", Some(Direction::Desc) => "↓" }
                                }
                            }
                        }
                    }
                }
                tbody {
                    onkeydown: move |event| {
                        let step = match event.key() {
                            Key::Home => Step::First,
                            Key::End => Step::Last,
                            _ => return,
                        };
                        if !event.modifiers().is_empty() {
                            return;
                        }
                        if let Some(next) = step.target(current, count, true) {
                            event.prevent_default();
                            active.set(next);
                            focus_id(&format!("{ROW}{next}"));
                        }
                    },
                    for (index , block) in rows.iter().enumerate() {
                        tr { key: "{block.id}", "data-testid": "prompt-row", onfocusin: move |_| active.set(index),
                            td { "data-label": "Name",
                                Link {
                                    to: address::edit(&project_id, &block.id, None),
                                    id: "{ROW}{index}",
                                    tabindex: if index == current { "0" } else { "-1" },
                                    title: "{block.source.name}",
                                    {truncate(&block.source.name, 50)}
                                }
                            }
                            td { "data-label": "Description", class: "muted", {truncate(block.source.description.as_deref().unwrap_or_default(), 200)} }
                            td { "data-label": "Has Draft", Mark { on: block.has_draft || block.active_version_id.is_none() } }
                            td { "data-label": "Is Published", Mark { on: block.active_version_id.is_some() } }
                            td { "data-label": "Updated", class: "muted",
                                time { datetime: "{block.updated_at}", {updated_time(&block.updated_at, &now)} }
                            }
                        }
                    }
                }
            }
            if rows.is_empty() {
                p { class: "prompt-none muted", role: "status",
                    if query.trim().is_empty() { "No prompts on this page" } else { "No Prompts match your search" }
                }
            }
        }
        if pages > 1 {
            Pagination { page, pages, is_previous, onturn: move |()| active.set(0) }
        }
    }
}

#[component]
fn Mark(on: bool) -> Element {
    rsx! {
        span { class: "prompt-mark", "data-on": on.to_string(),
            if on { {Icon::Done.draw()} } else { span { "aria-hidden": "true", "–" } }
            span { class: "visually-hidden", if on { "Yes" } else { "No" } }
        }
    }
}

#[component]
fn Pagination(
    page: Signal<usize>,
    pages: usize,
    is_previous: bool,
    onturn: EventHandler<()>,
) -> Element {
    let current = page();
    let mut turn = move |to: usize| {
        if !is_previous && to != current {
            page.set(to);
            onturn.call(());
        }
    };
    rsx! {
        nav { class: "prompt-pages", aria_label: "Prompt pages",
            Button { disabled: current == 0, onclick: move |_| turn(current.saturating_sub(1)), "Prev" }
            for (index , item) in page_items(current, pages).into_iter().enumerate() {
                match item {
                    PageItem::Gap => rsx! { span { key: "gap-{index}", "aria-hidden": "true", "…" } },
                    PageItem::Page(to) => rsx! {
                        button {
                            key: "page-{to}", r#type: "button", aria_label: "Page {to + 1}",
                            aria_current: if to == current { "page" },
                            onclick: move |_| turn(to),
                            "{to + 1}"
                        }
                    },
                }
            }
            Button { disabled: current + 1 >= pages, onclick: move |_| turn(current + 1), "Next" }
        }
    }
}
