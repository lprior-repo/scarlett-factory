pub enum RoundControl<T> {
    Continue,
    Break(T),
}

/// One concrete state machine step in a bounded round driver.
pub trait RoundDriver {
    type Output;
    type Error;

    fn round(
        &mut self,
        index: usize,
    ) -> impl Future<Output = Result<RoundControl<Self::Output>, Self::Error>>;
}

/// Runs one state machine for at most `max_rounds` rounds.
pub async fn drive<R: RoundDriver>(
    state: &mut R,
    max_rounds: usize,
) -> Result<Option<R::Output>, R::Error> {
    for index in 0..max_rounds {
        if let RoundControl::Break(value) = state.round(index).await? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}
