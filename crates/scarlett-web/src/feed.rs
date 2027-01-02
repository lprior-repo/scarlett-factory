use std::{cell::RefCell, collections::VecDeque};
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{Event, EventSource, MessageEvent};

use crate::api::{self, MoveResult};

mod project_stream;
pub(crate) use project_stream::{StreamEvent, use_project_events};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settlement {
    pub input_id: String,
    #[serde(flatten)]
    pub result: MoveResult,
}

#[derive(Clone, Copy)]
pub(super) struct ProjectFeed {
    pub connected: Signal<bool>,
    pub moves: Signal<VecDeque<Settlement>>,
    pub revision: Signal<u64>,
}

pub(super) fn use_project_feed(id: &str) -> ProjectFeed {
    let mut connected = use_signal(|| false);
    let mut moves = use_signal(VecDeque::new);
    let mut revision = use_signal(|| 0_u64);
    use_events(&api::feed_path(id), |feed| {
        feed.listen("open", move |_| {
            connected.set(true);
            *revision.write() += 1;
        })?;
        feed.listen("error", move |_| connected.set(false))?;
        feed.listen("feed", move |_| *revision.write() += 1)?;
        feed.listen("move", move |event| {
            match decode(event) {
                Some(settlement) => {
                    let mut recent = moves.write();
                    if recent.len() >= 32 {
                        recent.pop_front();
                    }
                    recent.push_back(settlement);
                }
                None => tracing::warn!("Invalid Factory card move event"),
            }
            *revision.write() += 1;
        })
    });
    ProjectFeed {
        connected,
        moves,
        revision,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn use_events(_: &str, _: impl FnOnce(&mut Feed) -> Result<(), JsValue>) {}

#[cfg(target_arch = "wasm32")]
pub(super) fn use_events(path: &str, setup: impl FnOnce(&mut Feed) -> Result<(), JsValue>) {
    use_hook(|| {
        Feed::open(path, setup)
            .map_err(|error| tracing::warn!(?error, "Couldn't listen to Factory changes"))
            .ok()
    });
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(event: Event) -> Option<T> {
    let message = event.dyn_into::<MessageEvent>().ok()?.data().as_string()?;
    serde_json::from_str(&message).ok()
}

type Listener = Closure<dyn FnMut(Event)>;

pub(super) struct Feed {
    source: RefCell<EventSource>,
    listeners: Vec<(&'static str, Listener)>,
    #[cfg(target_arch = "wasm32")]
    page: Vec<(&'static str, Listener)>,
}

impl Feed {
    #[cfg(target_arch = "wasm32")]
    fn open(
        path: &str,
        setup: impl FnOnce(&mut Feed) -> Result<(), JsValue>,
    ) -> Result<Rc<Self>, JsValue> {
        let mut feed = Feed {
            source: RefCell::new(EventSource::new(path)?),
            listeners: Vec::new(),
            page: Vec::new(),
        };
        setup(&mut feed)?;
        let window = web_sys::window().ok_or(JsValue::NULL)?;
        let feed = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            for name in ["pagehide", "pageshow"] {
                let weak = weak.clone();
                let handler: Listener = Closure::new(move |_| {
                    let Some(feed) = weak.upgrade() else { return };
                    if name == "pagehide" {
                        feed.source.borrow().close();
                    } else if let Err(error) = feed.resume() {
                        tracing::warn!(?error, "Couldn't restore Factory stream");
                    }
                });
                feed.page.push((name, handler));
            }
            feed
        });
        for (name, handler) in &feed.page {
            window.add_event_listener_with_callback(name, handler.as_ref().unchecked_ref())?;
        }
        Ok(feed)
    }

    #[cfg(target_arch = "wasm32")]
    fn resume(&self) -> Result<(), JsValue> {
        let mut source = self.source.borrow_mut();
        if source.ready_state() == EventSource::CLOSED {
            *source = EventSource::new(&source.url())?;
            for (name, handler) in &self.listeners {
                source.add_event_listener_with_callback(name, handler.as_ref().unchecked_ref())?;
            }
        }
        Ok(())
    }

    pub(super) fn listen(
        &mut self,
        name: &'static str,
        handle: impl FnMut(Event) + 'static,
    ) -> Result<(), JsValue> {
        let callback: Listener = Closure::new(handle);
        self.source
            .get_mut()
            .add_event_listener_with_callback(name, callback.as_ref().unchecked_ref())?;
        self.listeners.push((name, callback));
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Feed {
    fn drop(&mut self) {
        self.source.get_mut().close();
        if let Some(window) = web_sys::window() {
            for (name, handler) in &self.page {
                let _ = window
                    .remove_event_listener_with_callback(name, handler.as_ref().unchecked_ref());
            }
        }
    }
}
