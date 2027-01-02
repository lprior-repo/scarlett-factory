use js_sys::{Function, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClipboardUnavailable;

pub(super) fn start_write(text: &str) -> Result<JsFuture, ClipboardUnavailable> {
    let window = web_sys::window().ok_or(ClipboardUnavailable)?;
    let navigator =
        Reflect::get(&window, &JsValue::from_str("navigator")).map_err(|_| ClipboardUnavailable)?;
    let clipboard = Reflect::get(&navigator, &JsValue::from_str("clipboard"))
        .map_err(|_| ClipboardUnavailable)?;
    if clipboard.is_undefined() || clipboard.is_null() {
        return Err(ClipboardUnavailable);
    }
    let write = Reflect::get(&clipboard, &JsValue::from_str("writeText"))
        .map_err(|_| ClipboardUnavailable)?
        .dyn_into::<Function>()
        .map_err(|_| ClipboardUnavailable)?;
    let promise = write
        .call1(&clipboard, &JsValue::from_str(text))
        .map_err(|_| ClipboardUnavailable)?
        .dyn_into::<Promise>()
        .map_err(|_| ClipboardUnavailable)?;
    Ok(JsFuture::from(promise))
}

pub(super) async fn finish(write: JsFuture) -> Result<(), ClipboardUnavailable> {
    write.await.map(|_| ()).map_err(|_| ClipboardUnavailable)
}
