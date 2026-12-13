use std::{collections::VecDeque, rc::Rc};

use dioxus::prelude::*;
use serde::Deserialize;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{Event, EventSource, MessageEvent};

use crate::api::{self, MoveResult};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settlement {
    pub input_id: String,
    #[serde(flatten)]
    pub result: MoveResult,
}

pub(super) fn use_project_feed(
    id: &str,
    refresh: impl Fn() + Clone + 'static,
) -> (Signal<bool>, Signal<VecDeque<Settlement>>) {
    let mut connected = use_signal(|| false);
    let mut moves = use_signal(VecDeque::new);
    use_events(&api::feed_path(id), |feed| {
        let open = refresh.clone();
        let changed = refresh.clone();
        feed.listen("open", move |_| {
            connected.set(true);
            open();
        })?;
        feed.listen("error", move |_| connected.set(false))?;
        feed.listen("feed", move |_| changed())?;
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
            refresh();
        })
    });
    (connected, moves)
}

pub(super) fn use_events(path: &str, setup: impl FnOnce(&mut Feed) -> Result<(), JsValue>) {
    use_hook(|| {
        EventSource::new(path)
            .and_then(|source| {
                let mut feed = Feed {
                    source,
                    listeners: Vec::new(),
                };
                setup(&mut feed)?;
                Ok(Rc::new(feed))
            })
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
    source: EventSource,
    listeners: Vec<(&'static str, Listener)>,
}

impl Feed {
    pub(super) fn listen(
        &mut self,
        name: &'static str,
        handle: impl FnMut(Event) + 'static,
    ) -> Result<(), JsValue> {
        let callback: Listener = Closure::new(handle);
        self.source
            .add_event_listener_with_callback(name, callback.as_ref().unchecked_ref())?;
        self.listeners.push((name, callback));
        Ok(())
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.source.close();
        for (name, callback) in &self.listeners {
            if let Err(error) = self
                .source
                .remove_event_listener_with_callback(name, callback.as_ref().unchecked_ref())
            {
                tracing::warn!(?error, name, "Couldn't remove a Factory feed handler");
            }
        }
    }
}
