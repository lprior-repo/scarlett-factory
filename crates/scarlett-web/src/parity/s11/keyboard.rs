use dioxus::prelude::*;

pub fn insert_tab(value: &str, start: usize, end: usize) -> (String, usize) {
    let start = start.min(value.len());
    let end = end.min(value.len()).max(start);
    if !value.is_char_boundary(start) || !value.is_char_boundary(end) {
        return (value.to_owned(), start);
    }
    let mut updated = String::with_capacity(value.len() + 2);
    updated.push_str(&value[..start]);
    updated.push_str("  ");
    updated.push_str(&value[end..]);
    (updated, start + 2)
}

fn byte_offset(value: &str, utf16_offset: usize) -> usize {
    let mut units = 0;
    for (index, character) in value.char_indices() {
        if units >= utf16_offset {
            return index;
        }
        units += character.len_utf16();
        if units > utf16_offset {
            return index;
        }
    }
    value.len()
}

pub fn utf16_offset(value: &str, byte_offset: usize) -> usize {
    value.get(..byte_offset.min(value.len())).map_or_else(
        || value.encode_utf16().count(),
        |prefix| prefix.encode_utf16().count(),
    )
}

#[cfg(target_arch = "wasm32")]
pub fn selection(event: &KeyboardEvent, sql: &str) -> (usize, usize) {
    use dioxus_web::WebEventExt;
    use wasm_bindgen::JsCast;

    let Some(native) = event.data.try_as_web_event() else {
        return (0, 0);
    };
    let Some(target) = native.target() else {
        return (0, 0);
    };
    let Ok(textarea) = target.dyn_into::<web_sys::HtmlTextAreaElement>() else {
        return (0, 0);
    };
    let start = textarea
        .selection_start()
        .ok()
        .flatten()
        .map_or(0, |value| value as usize);
    let end = textarea
        .selection_end()
        .ok()
        .flatten()
        .map_or(start, |value| value as usize);
    (byte_offset(sql, start), byte_offset(sql, end))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn selection(_event: &KeyboardEvent, _sql: &str) -> (usize, usize) {
    (0, 0)
}

#[cfg(target_arch = "wasm32")]
pub fn restore_caret(position: usize) {
    use wasm_bindgen::JsCast;

    let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("insight-sql"))
    else {
        return;
    };
    let Ok(textarea) = element.dyn_into::<web_sys::HtmlTextAreaElement>() else {
        return;
    };
    let position = position as u32;
    let _ = textarea.set_selection_range(position, position);
    let _ = textarea.focus();
}

#[cfg(not(target_arch = "wasm32"))]
pub fn restore_caret(_position: usize) {}
