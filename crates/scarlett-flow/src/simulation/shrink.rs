#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShrinkResult<T> {
    pub trace: Vec<T>,
    pub attempts: usize,
}

pub fn shrink_trace<T, F>(trace: &[T], mut fails: F) -> ShrinkResult<T>
where
    T: Clone,
    F: FnMut(&[T]) -> bool,
{
    let mut current = trace.to_vec();
    let mut attempts = 1;
    if !fails(&current) {
        return ShrinkResult {
            trace: current,
            attempts,
        };
    }
    if current.is_empty() {
        return ShrinkResult {
            trace: current,
            attempts,
        };
    }
    let mut granularity = 2usize;
    while !current.is_empty() {
        let chunk = current.len().div_ceil(granularity);
        let mut reduced = false;
        let mut start = 0;
        while start < current.len() {
            let end = (start + chunk).min(current.len());
            let mut candidate = Vec::with_capacity(current.len() - (end - start));
            candidate.extend_from_slice(&current[..start]);
            candidate.extend_from_slice(&current[end..]);
            attempts += 1;
            if fails(&candidate) {
                current = candidate;
                granularity = granularity.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
            start = end;
        }
        if !reduced {
            if granularity >= current.len() {
                break;
            }
            granularity = (granularity * 2).min(current.len());
        }
    }
    ShrinkResult {
        trace: current,
        attempts,
    }
}
