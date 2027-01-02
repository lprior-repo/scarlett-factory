use dioxus::prelude::*;

use super::api::{Client, ClientFuture};
use super::common::ClientError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadKey {
    pub project_id: String,
    pub resource_id: String,
}

impl LoadKey {
    pub fn new(project_id: &str, resource_id: &str) -> Self {
        Self {
            project_id: project_id.to_owned(),
            resource_id: resource_id.to_owned(),
        }
    }

    pub fn cache_key(&self) -> String {
        format!("{}/{}", self.project_id, self.resource_id)
    }
}

#[derive(Clone, Debug)]
pub struct Loaded<T> {
    pub key: LoadKey,
    pub data: Option<T>,
    pub error: Option<ClientError>,
    pub loading: bool,
    pub attempt: u64,
}

impl<T> Loaded<T> {
    fn pending(key: LoadKey) -> Self {
        Self {
            key,
            data: None,
            error: None,
            loading: true,
            attempt: 0,
        }
    }

    pub fn data_for(&self, key: &LoadKey) -> Option<&T> {
        if self.key == *key {
            self.data.as_ref()
        } else {
            None
        }
    }
}

pub fn use_loaded<T: Clone + 'static>(
    client: Client,
    project_id: String,
    resource_id: impl Into<String>,
    load: impl Fn(Client) -> ClientFuture<T> + Clone + 'static,
) -> (LoadKey, Signal<Loaded<T>>, Callback<()>) {
    let key = LoadKey::new(&project_id, &resource_id.into());
    let mut state = use_signal(|| Loaded::pending(key.clone()));
    if state.peek().key != key {
        state.set(Loaded::pending(key.clone()));
    }
    let mut refresh = use_signal(|| 0_u64);
    let mut generation = use_signal(|| 0_u64);
    let key_for_return = key.clone();
    use_effect(use_reactive!(|(key, project_id, refresh)| {
        let _ = refresh;
        let request_id = generation.peek().wrapping_add(1);
        generation.set(request_id);
        let request_key = key.clone();
        let request_project = project_id.clone();
        let request_client = client.clone();
        let load = load.clone();
        let previous = state.peek().clone();
        state.set(Loaded {
            key,
            data: previous.data,
            error: None,
            loading: true,
            attempt: request_id,
        });
        spawn(async move {
            if request_client.project_id != request_project {
                return;
            }
            let result = load(request_client).await;
            let mut state = state;
            let current = state.peek();
            if current.key != request_key || current.attempt != request_id {
                return;
            }
            drop(current);
            let mut current = state.write();
            current.loading = false;
            match result {
                Ok(data) => {
                    current.data = Some(data);
                    current.error = None;
                }
                Err(error) => {
                    current.data = None;
                    current.error = Some(error);
                }
            }
        });
    }));
    let retry = use_callback(move |_| {
        let next = refresh.peek().wrapping_add(1);
        refresh.set(next);
    });
    (key_for_return, state, retry)
}

pub fn client_for(project_id: &str, client: Client) -> Option<Client> {
    (client.project_id == project_id).then_some(client)
}
