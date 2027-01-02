use std::rc::Rc;

use dioxus::prelude::*;

use super::ansi;
use super::log_buffer::{
    LogBuffer, ROW_HEIGHT_PX, anchored_scroll_top, bottom_scroll_top, is_at_bottom, truncate_line,
    visible_range,
};
use super::num::{pixels, usize_to_f64};

const DEFAULT_VIEWPORT_PX: f64 = 400.0;

#[derive(Clone, Copy)]
struct ScrollState {
    top: Signal<f64>,
    viewport: Signal<f64>,
    following: Signal<bool>,
    mounted: Signal<Option<Rc<MountedData>>>,
}

impl ScrollState {
    fn jump(mut self, pixels_from_top: f64) {
        self.top.set(pixels_from_top);
        let mounted = self.mounted.peek();
        if let Some(element) = mounted
            .as_ref()
            .and_then(|mounted| mounted.downcast::<web_sys::Element>())
        {
            element.set_scroll_top(pixels(pixels_from_top));
        }
    }

    fn scrolled(mut self, data: &ScrollData, tail: bool, total: usize) {
        let top = data.scroll_top();
        let visible = f64::from(data.client_height());
        self.top.set(top);
        if visible > 0.0 {
            self.viewport.set(visible);
        }
        if tail {
            self.following.set(is_at_bottom(top, visible, total));
        }
    }
}

fn use_scroll_state(buffer: ReadSignal<LogBuffer>, tail: bool) -> ScrollState {
    let state = ScrollState {
        top: use_signal(|| 0.0_f64),
        viewport: use_signal(|| DEFAULT_VIEWPORT_PX),
        following: use_signal(|| tail),
        mounted: use_signal(|| None::<Rc<MountedData>>),
    };
    let mut last = use_signal(|| (buffer.peek().base(), buffer.peek().len()));
    use_effect(move || {
        let (base, len) = {
            let current = buffer.read();
            (current.base(), current.len())
        };
        let (old_base, old_len) = *last.peek();
        if (base, len) == (old_base, old_len) {
            return;
        }
        last.set((base, len));
        let target = if *state.following.peek() {
            bottom_scroll_top(*state.viewport.peek(), len)
        } else {
            anchored_scroll_top(*state.top.peek(), old_base, base)
        };
        if target != *state.top.peek() {
            state.jump(target);
        }
    });
    state
}

fn log_row(buffer: &LogBuffer, index: usize, numbered: bool) -> Element {
    let absolute = buffer
        .base()
        .saturating_add(u64::try_from(index).map_or(u64::MAX, |wide| wide));
    let (line, omitted) = truncate_line(buffer.line(index).map_or("", |text| text));
    let spans = ansi::parse_line(line);
    rsx! {
        div { key: "{absolute}", class: "view-log-row",
            if numbered {
                span { class: "view-log-no", "aria-hidden": "true", "{absolute + 1}" }
            }
            for (position, span) in spans.iter().enumerate() {
                if span.style.is_plain() {
                    "{span.text}"
                } else {
                    span { key: "{position}", class: span.style.classes(), "{span.text}" }
                }
            }
            if omitted > 0 {
                span { class: "view-log-cut", " … {omitted} more characters" }
            }
        }
    }
}

#[component]
fn LogNotices(evicted_older: u64, has_older: bool, on_load_older: EventHandler<()>) -> Element {
    rsx! {
        if evicted_older > 0 || has_older {
            div { class: "view-log-notices", role: "status",
                if evicted_older > 0 {
                    span { "{evicted_older} older lines dropped from this view." }
                }
                if has_older {
                    button { r#type: "button", onclick: move |_| on_load_older.call(()), "Load older" }
                }
            }
        }
    }
}

#[component]
pub(crate) fn LogView(
    buffer: ReadSignal<LogBuffer>,
    label: String,
    #[props(default)] numbered: bool,
    #[props(default)] tail: bool,
    #[props(default)] has_older: bool,
    #[props(default)] on_load_older: EventHandler<()>,
) -> Element {
    let mut scroll = use_scroll_state(buffer, tail);
    let current = buffer.read();
    let total = current.len();
    let range = visible_range(total, (scroll.top)(), (scroll.viewport)());
    let padding = usize_to_f64(range.start) * ROW_HEIGHT_PX;
    let height = usize_to_f64(total) * ROW_HEIGHT_PX;
    rsx! {
        div { class: "view-log",
            LogNotices { evicted_older: current.evicted_older(), has_older, on_load_older }
            div {
                class: "view-log-scroll",
                role: "region",
                tabindex: "0",
                "aria-label": "{label}",
                onmounted: move |event| {
                    scroll.mounted.set(Some(event.data()));
                    if tail {
                        scroll.jump(bottom_scroll_top(*scroll.viewport.peek(), buffer.peek().len()));
                    }
                },
                onscroll: move |event| scroll.scrolled(&event.data(), tail, buffer.peek().len()),
                div {
                    class: "view-log-inner",
                    style: "height: {height}px; padding-top: {padding}px;",
                    for index in range {
                        {log_row(&current, index, numbered)}
                    }
                }
            }
        }
    }
}
