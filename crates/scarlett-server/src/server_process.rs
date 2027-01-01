use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::Instant;

static STARTED: OnceLock<Instant> = OnceLock::new();
static LISTENING: OnceLock<SocketAddr> = OnceLock::new();

pub(crate) fn mark_started() {
    STARTED.get_or_init(Instant::now);
}

pub(crate) fn started_at() -> Option<Instant> {
    STARTED.get().copied()
}

pub(crate) fn mark_listening(address: SocketAddr) {
    LISTENING.get_or_init(|| address);
}

pub(crate) fn listening() -> Option<SocketAddr> {
    LISTENING.get().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_mark_never_moves_the_process_start() {
        mark_started();
        let first = started_at();
        assert!(first.is_some());
        mark_started();
        assert_eq!(started_at(), first);
    }
}
