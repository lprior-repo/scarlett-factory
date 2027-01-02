use dioxus::prelude::*;

use super::api::{Client, ClientFuture};
use super::common::ClientError;

#[derive(Clone, Debug)]
pub struct Loaded<T> {
    pub data: Option<T>,
    pub error: Option<ClientError>,
    pub loading: bool,
    pub attempt: u64,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            data: None,
            error: None,
            loading: false,
            attempt: 0,
        }
    }
}

pub fn use_loaded<T: Clone + 'static>(
    client: Client,
    project_id: String,
    _request: String,
    load: impl Fn(Client) -> ClientFuture<T> + Clone + 'static,
) -> (Signal<Loaded<T>>, Callback<()>) {
    let mut state = use_signal(|| Loaded {
        loading: true,
        ..Loaded::default()
    });
    let attempt = use_signal(|| 0_u64);
    let generation = attempt();
    use_effect(use_reactive!(|(
        project_id,
        client,
        _request,
        generation,
    )| {
        let load = load.clone();
        state.write().loading = true;
        state.write().error = None;
        state.write().data = None;
        state.write().attempt = generation;
        spawn(async move {
            if client.project_id != project_id {
                return;
            }
            let result = load(client).await;
            if state.peek().attempt != generation {
                return;
            }
            let mut current = state.write();
            current.loading = false;
            match result {
                Ok(data) => {
                    current.data = Some(data);
                    current.error = None;
                }
                Err(error) => current.error = Some(error),
            }
        });
    }));
    let retry = use_callback(move |_| {
        let next = attempt.peek().wrapping_add(1);
        attempt.set(next);
    });
    (state, retry)
}

pub fn client_for(project_id: &str, client: Client) -> Option<Client> {
    (client.project_id == project_id).then_some(client)
}
