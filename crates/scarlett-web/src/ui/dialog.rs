use dioxus::prelude::*;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};
use wasm_bindgen::JsCast;
use web_sys::{HtmlDialogElement, HtmlElement};

static NEXT_TITLE: AtomicU32 = AtomicU32::new(0);

struct Opened {
    dialog: HtmlDialogElement,
    opener: Option<HtmlElement>,
}

fn active_element() -> Option<HtmlElement> {
    web_sys::window()?
        .document()?
        .active_element()?
        .dyn_into::<HtmlElement>()
        .ok()
}

fn give_back(opened: Opened) {
    opened.dialog.close();
    if let Some(opener) = opened.opener
        && let Err(error) = opener.focus()
    {
        tracing::warn!(?error, "Could not return focus after closing a dialog");
    }
}

#[component]
pub(crate) fn Dialog(
    title: String,
    #[props(default)] class: &'static str,
    #[props(default)] alert: bool,
    #[props(default = true)] dismissible: bool,
    on_close: EventHandler<()>,
    children: Element,
) -> Element {
    let title_id = use_hook(|| {
        format!(
            "dialog-title-{}",
            NEXT_TITLE.fetch_add(1, Ordering::Relaxed)
        )
    });
    let opened = use_hook(|| Rc::new(RefCell::new(None::<Opened>)));
    use_drop({
        let opened = Rc::clone(&opened);
        move || {
            if let Some(opened) = opened.borrow_mut().take() {
                give_back(opened);
            }
        }
    });
    rsx! {
        dialog {
            class: "ui-dialog {class}",
            role: alert.then_some("alertdialog"),
            aria_labelledby: "{title_id}",
            onmounted: move |event: MountedEvent| {
                let dialog = event
                    .downcast::<web_sys::Element>()
                    .and_then(|element| element.dyn_ref::<HtmlDialogElement>())
                    .cloned();
                let Some(dialog) = dialog else {
                    tracing::warn!("A dialog was not rendered as a dialog element");
                    on_close.call(());
                    return;
                };
                let opener = active_element();
                match dialog.show_modal() {
                    Ok(()) => *opened.borrow_mut() = Some(Opened { dialog, opener }),
                    Err(error) => {
                        tracing::warn!(?error, "Could not open a dialog");
                        on_close.call(());
                    }
                }
            },
            oncancel: move |event| {
                event.prevent_default();
                if dismissible {
                    on_close.call(());
                }
            },
            h3 { id: "{title_id}", "{title}" }
            {children}
        }
    }
}
