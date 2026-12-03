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
    use_hook(|| {
        let source = match EventSource::new(&api::feed_path(id)) {
            Ok(source) => source,
            Err(error) => {
                tracing::warn!(?error, "Couldn't subscribe to Factory changes");
                return None;
            }
        };
        let mut feed = Feed {
            source,
            listeners: Vec::with_capacity(4),
        };
        let open = refresh.clone();
        let changed = refresh.clone();
        let result = (|| {
            feed.listen("open", move |_| {
                connected.set(true);
                open();
            })?;
            feed.listen("error", move |_| connected.set(false))?;
            feed.listen("feed", move |_| changed())?;
            feed.listen("move", move |event| {
                match read_settlement(event) {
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
        })();
        match result {
            Ok(()) => Some(Rc::new(feed)),
            Err(error) => {
                tracing::warn!(?error, "Couldn't listen to Factory changes");
                None
            }
        }
    });
    (connected, moves)
}

fn read_settlement(event: Event) -> Option<Settlement> {
    let message = event.dyn_into::<MessageEvent>().ok()?.data().as_string()?;
    serde_json::from_str(&message).ok()
}

type Listener = Closure<dyn FnMut(Event)>;

struct Feed {
    source: EventSource,
    listeners: Vec<(&'static str, Listener)>,
}

impl Feed {
    fn listen(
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
