use super::*;

pub(crate) async fn run(
    _storage: ProjectReads,
    _feed: Arc<Feed>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> u64 {
    drop(stop.wait_for(|stopped| *stopped).await);
    0
}
