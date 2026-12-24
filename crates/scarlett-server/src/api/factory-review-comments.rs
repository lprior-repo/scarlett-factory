use super::ProjectReads;

pub(crate) async fn run(
    _storage: ProjectReads,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> u64 {
    drop(stop.wait_for(|stopped| *stopped).await);
    0
}
