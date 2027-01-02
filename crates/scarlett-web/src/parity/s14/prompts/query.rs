use std::{future::Future, rc::Rc};

use dioxus::prelude::*;

use super::{api::Failure, widgets::use_window_event};

struct Entry<K, T> {
    data: Option<(K, Rc<T>)>,
    error: Option<(K, Failure)>,
    busy: bool,
}

pub(super) struct Query<K: 'static, T: 'static> {
    key: K,
    keep_previous: bool,
    entry: Signal<Entry<K, T>>,
    round: Signal<u32>,
    revision: Signal<u64>,
}

impl<K: PartialEq, T> Query<K, T> {
    pub(super) fn data(&self) -> Option<Rc<T>> {
        self.entry
            .read()
            .data
            .as_ref()
            .filter(|(key, _)| self.keep_previous || *key == self.key)
            .map(|(_, data)| data.clone())
    }

    pub(super) fn error(&self) -> Option<Failure> {
        self.entry
            .read()
            .error
            .as_ref()
            .filter(|(key, _)| *key == self.key)
            .map(|(_, error)| error.clone())
    }

    pub(super) fn shows_previous(&self) -> bool {
        self.entry
            .read()
            .data
            .as_ref()
            .is_some_and(|(key, _)| *key != self.key)
            && self.error().is_none()
    }

    pub(super) fn refresher(&self) -> Refresh {
        Refresh {
            round: self.round,
            busy: self.entry.read().busy,
            revision: self.revision,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Refresh {
    round: Signal<u32>,
    pub(super) busy: bool,
    revision: Signal<u64>,
}

impl Refresh {
    pub(super) fn revision(&self) -> u64 {
        (self.revision)()
    }

    pub(super) fn run(mut self) {
        if let Ok(mut round) = self.round.try_write() {
            *round = round.wrapping_add(1);
        }
    }
}

pub(super) fn use_query<K, T, F>(
    key: K,
    keep_previous: bool,
    fetch: impl Fn(K) -> F + 'static,
) -> Query<K, T>
where
    K: Clone + PartialEq + 'static,
    T: 'static,
    F: Future<Output = Result<T, Failure>> + 'static,
{
    let mut entry = use_signal(|| Entry {
        data: None,
        error: None,
        busy: true,
    });
    let round = use_signal(|| 0u32);
    let mut revision = use_signal(|| 0u64);
    let _task = use_resource(use_reactive!(|key| {
        round();
        let request = fetch(key.clone());
        async move {
            entry.write().busy = true;
            let result = request.await;
            let mut entry = entry.write();
            entry.busy = false;
            let succeeded = match result {
                Ok(data) => {
                    entry.error = None;
                    entry.data = Some((key, Rc::new(data)));
                    true
                }
                Err(error) => {
                    entry.error = Some((key, error));
                    false
                }
            };
            drop(entry);
            if succeeded {
                revision += 1;
            }
        }
    }));
    let query = Query {
        key,
        keep_previous,
        entry,
        round,
        revision,
    };
    let refresh = Refresh {
        round,
        busy: false,
        revision,
    };
    use_window_event("visibilitychange", move |_: web_sys::Event| {
        let visible = web_sys::window()
            .and_then(|window| window.document())
            .is_some_and(|document| !document.hidden());
        if visible {
            refresh.run();
        }
    });
    use_window_event("online", move |_: web_sys::Event| refresh.run());
    query
}
