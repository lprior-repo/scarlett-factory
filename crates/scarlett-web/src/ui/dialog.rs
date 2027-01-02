use crate::shell::ErrorNotice;
use dioxus::prelude::*;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{HtmlDialogElement, HtmlElement};

static NEXT_TITLE: AtomicU32 = AtomicU32::new(0);

struct Opened {
    dialog: HtmlDialogElement,
    opener: Option<HtmlElement>,
    onclose: Closure<dyn FnMut(web_sys::Event)>,
}

fn active_element() -> Option<HtmlElement> {
    web_sys::window()?
        .document()?
        .active_element()?
        .dyn_into::<HtmlElement>()
        .ok()
}

fn fire_once(fired: &Rc<RefCell<bool>>, on_close: EventHandler<()>) {
    if !*fired.borrow() {
        *fired.borrow_mut() = true;
        on_close.call(());
    }
}
fn give_back(opened: Opened) {
    let _ = opened
        .dialog
        .remove_event_listener_with_callback("close", opened.onclose.as_ref().unchecked_ref());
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
    let fired = use_hook(|| Rc::new(RefCell::new(false)));
    let fired_onmounted = Rc::clone(&fired);
    let mut error = use_signal(|| None::<String>);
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
                    error.set(Some("A dialog was not rendered as a dialog element".to_string()));
                    fire_once(&fired_onmounted, on_close);
                    return;
                };
                let opener = active_element();
                match dialog.show_modal() {
                    Ok(()) => {
                        let close_fired = Rc::clone(&fired_onmounted);
                        let onclose = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
                            fire_once(&close_fired, on_close);
                        });
                        if let Err(listener_error) = dialog.add_event_listener_with_callback(
                            "close",
                            onclose.as_ref().unchecked_ref(),
                        ) {
                            tracing::warn!(?listener_error, "Could not listen for dialog close");
                        }
                        *opened.borrow_mut() = Some(Opened { dialog, opener, onclose });
                    }
                    Err(show_error) => {
                        error.set(Some(format!("Could not open a dialog: {show_error:?}")));
                        fire_once(&fired_onmounted, on_close);
                    }
                }
            },
            oncancel: move |event| {
                event.prevent_default();
                if dismissible {
                    fire_once(&fired, on_close);
                }
            },
            h3 { id: "{title_id}", "{title}" }
            {children}
        }
        if let Some(message) = error() {
            ErrorNotice { message }
        }
    }
}
