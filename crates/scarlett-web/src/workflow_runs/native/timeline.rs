use std::ops::Range;
use std::rc::Rc;

use dioxus::prelude::*;
use serde_json::Value;

const PAGE_SIZE: usize = 10;

// Count pages back from the latest frame, retaining server order within each page.
fn page_range(total: usize, page: usize) -> Range<usize> {
    let oldest = total.saturating_sub(1) / PAGE_SIZE;
    let end = total - page.min(oldest) * PAGE_SIZE;
    end.saturating_sub(PAGE_SIZE)..end
}

#[component]
pub(super) fn Timeline(report: Rc<Value>) -> Element {
    let mut page = use_signal(|| 0_usize);
    let Some(frames) = report.get("timeline").and_then(Value::as_array) else {
        return rsx! { p { "Not available." } };
    };
    let total = frames.len();
    let range = page_range(total, page());
    let Some(entries) = frames.get(range.clone()).filter(|slice| !slice.is_empty()) else {
        return rsx! { p { "No entries recorded." } };
    };
    let Ok(json) = serde_json::to_string_pretty(entries) else {
        return rsx! { p { role: "alert", "Could not display timeline frames." } };
    };
    let first = range.start + 1;
    let last = range.end;
    let current = (total - last) / PAGE_SIZE;
    rsx! {
        p { id: "native-timeline-range", role: "status", "Frames {first}–{last} of {total}" }
        button {
            id: "native-timeline-older", r#type: "button", disabled: first == 1,
            aria_controls: "native-timeline-json",
            onclick: move |_| page.set(current + 1), "Older frames"
        }
        button {
            id: "native-timeline-newer", r#type: "button", disabled: last == total,
            aria_controls: "native-timeline-json",
            onclick: move |_| page.set(current.saturating_sub(1)), "Newer frames"
        }
        pre { id: "native-timeline-json", tabindex: "0", aria_label: "Timeline frames",
            if total <= PAGE_SIZE {
                span { id: "native-timeline-all", "{json}" }
            } else {
                "{json}"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::page_range;

    #[test]
    fn empty_and_single_page_timelines_stay_in_bounds() {
        assert_eq!(page_range(0, 0), 0..0);
        assert_eq!(page_range(1, 0), 0..1);
        assert_eq!(page_range(10, 0), 0..10);
        assert_eq!(page_range(10, usize::MAX), 0..10);
    }

    #[test]
    fn newest_page_is_full_and_only_the_oldest_can_be_partial() {
        assert_eq!(page_range(21, 0), 11..21);
        assert_eq!(page_range(21, 1), 1..11);
        assert_eq!(page_range(21, 2), 0..1);
        assert_eq!(page_range(21, usize::MAX), 0..1);
    }

    #[test]
    fn exact_multiple_has_no_empty_extra_page() {
        assert_eq!(page_range(20, 0), 10..20);
        assert_eq!(page_range(20, 1), 0..10);
        assert_eq!(page_range(20, 2), 0..10);
    }
}
