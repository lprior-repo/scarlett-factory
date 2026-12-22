use std::future::Future;

pub enum RoundControl<T> {
    Continue,
    Break(T),
}

/// One concrete state machine step in a bounded round driver.
pub(crate) trait LocalRoundDriver {
    type Output;
    type Error;

    async fn before_round(&mut self, _index: usize) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn round(&mut self, index: usize) -> Result<RoundControl<Self::Output>, Self::Error>;
}

pub trait RoundDriver: Send {
    type Output: Send;
    type Error: Send;

    fn before_round(
        &mut self,
        _index: usize,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        async { Ok(()) }
    }

    fn round(
        &mut self,
        index: usize,
    ) -> impl Future<Output = Result<RoundControl<Self::Output>, Self::Error>> + Send;
}
#[derive(Debug, PartialEq, Eq)]
pub enum DriveOutcome<T> {
    Stopped(T),
    LimitReached,
}

/// Runs one state machine for at most `max_rounds` transitions.
pub async fn drive<R: RoundDriver>(
    state: &mut R,
    max_rounds: usize,
) -> Result<DriveOutcome<R::Output>, R::Error> {
    for index in 0..max_rounds {
        state.before_round(index).await?;
        if let RoundControl::Break(value) = state.round(index).await? {
            return Ok(DriveOutcome::Stopped(value));
        }
    }
    Ok(DriveOutcome::LimitReached)
}

pub(crate) async fn drive_local<R: LocalRoundDriver>(
    state: &mut R,
    max_rounds: usize,
) -> Result<DriveOutcome<R::Output>, R::Error> {
    for index in 0..max_rounds {
        state.before_round(index).await?;
        if let RoundControl::Break(value) = state.round(index).await? {
            return Ok(DriveOutcome::Stopped(value));
        }
    }
    Ok(DriveOutcome::LimitReached)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Script {
        continue_rounds: usize,
        fail_before: Option<usize>,
        before: Vec<usize>,
        rounds: Vec<usize>,
    }

    impl RoundDriver for Script {
        type Output = usize;
        type Error = ();

        async fn before_round(&mut self, index: usize) -> Result<(), Self::Error> {
            self.before.push(index);
            if self.fail_before == Some(index) {
                Err(())
            } else {
                Ok(())
            }
        }

        async fn round(
            &mut self,
            index: usize,
        ) -> Result<RoundControl<Self::Output>, Self::Error> {
            self.rounds.push(index);
            Ok(if index >= self.continue_rounds {
                RoundControl::Break(index)
            } else {
                RoundControl::Continue
            })
        }
    }

    #[tokio::test]
    async fn records_bounded_indexes_and_stops_before_another_transition() {
        let mut state = Script {
            continue_rounds: 2,
            fail_before: None,
            before: Vec::new(),
            rounds: Vec::new(),
        };
        let result = drive(&mut state, 5).await;
        assert_eq!(result, Ok(DriveOutcome::Stopped(2)));
        assert_eq!(state.before, [0, 1, 2]);
        assert_eq!(state.rounds, [0, 1, 2]);
    }

    #[tokio::test]
    async fn reports_limit_when_every_allowed_transition_continues() {
        let mut state = Script {
            continue_rounds: usize::MAX,
            fail_before: None,
            before: Vec::new(),
            rounds: Vec::new(),
        };
        let result = drive(&mut state, 3).await;
        assert_eq!(result, Ok(DriveOutcome::LimitReached));
        assert_eq!(state.before, [0, 1, 2]);
        assert_eq!(state.rounds, [0, 1, 2]);
    }

    #[tokio::test]
    async fn admission_failure_prevents_the_transition() {
        let mut state = Script {
            continue_rounds: usize::MAX,
            fail_before: Some(1),
            before: Vec::new(),
            rounds: Vec::new(),
        };
        assert_eq!(drive(&mut state, 3).await, Err(()));
        assert_eq!(state.before, [0, 1]);
        assert_eq!(state.rounds, [0]);
    }
}
