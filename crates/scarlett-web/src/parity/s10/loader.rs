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
    load: impl Fn(Client) -> ClientFuture<T> + Clone + 'static,
) -> (Signal<Loaded<T>>, Callback<()>) {
    let mut state = use_signal(|| Loaded {
        loading: true,
        ..Loaded::default()
    });
    let attempt = use_signal(|| 0_u64);
    use_effect(move || {
        let generation = attempt();
        let client = client.clone();
        let project_id = project_id.clone();
        let load = load.clone();
        spawn(async move {
            if client.project_id != project_id {
                return;
            }
            let result = load(client).await;
            let mut state = state;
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
    });
    let retry = use_callback(move |_| {
        let next = attempt.peek().wrapping_add(1);
        let mut attempt = attempt;
        attempt.set(next);
        let mut state = state;
        let mut current = state.write();
        current.attempt = next;
        current.loading = true;
        current.error = None;
    });
    (state, retry)
}

pub fn client_for(project_id: &str, client: Client) -> Option<Client> {
    (client.project_id == project_id).then_some(client)
}
