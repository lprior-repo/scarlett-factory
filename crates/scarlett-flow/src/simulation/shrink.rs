#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShrinkResult<T> {
    pub trace: Vec<T>,
    pub attempts: usize,
}

const MAX_SHRINK_PASSES: usize = 4096;
const MAX_CHUNK_TRIALS: usize = 4096;

fn remove_slice<T>(current: &[T], start: usize, end: usize) -> Vec<T>
where
    T: Clone,
{
    assert!(start <= end);
    assert!(end <= current.len());
    assert!(start < current.len());
    let removed = end - start;
    assert!(removed >= 1);
    let mut candidate = Vec::with_capacity(current.len() - removed);
    assert!(start <= current.len());
    candidate.extend_from_slice(&current[..start]);
    assert!(end <= current.len());
    candidate.extend_from_slice(&current[end..]);
    assert!(candidate.len() + removed == current.len());
    candidate
}

pub fn shrink_trace<T, F>(trace: &[T], mut fails: F) -> ShrinkResult<T>
where
    T: Clone,
    F: FnMut(&[T]) -> bool,
{
    let mut current = trace.to_vec();
    let mut attempts: usize = 1;
    assert_eq!(attempts, 1);
    assert!(current.len() == trace.len());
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
    let mut granularity: usize = 2;
    assert_eq!(granularity, 2);
    let mut pass: usize = 0;
    while pass < MAX_SHRINK_PASSES && !current.is_empty() {
        assert!(pass < MAX_SHRINK_PASSES);
        assert!(granularity >= 2);
        assert!(!current.is_empty());
        let chunk = current.len().div_ceil(granularity);
        assert!(chunk >= 1);
        assert!(chunk <= current.len());
        let mut reduced = false;
        let mut start: usize = 0;
        let mut trial: usize = 0;
        while start < current.len() && trial < MAX_CHUNK_TRIALS {
            assert!(trial < MAX_CHUNK_TRIALS);
            assert!(start < current.len());
            assert!(start < usize::MAX - chunk);
            let end = (start + chunk).min(current.len());
            assert!(end > start);
            assert!(end <= current.len());
            let candidate = remove_slice(&current, start, end);
            assert!(attempts < usize::MAX);
            attempts += 1;
            assert!(attempts >= 2);
            if fails(&candidate) {
                current = candidate;
                if granularity > 2 {
                    granularity -= 1;
                }
                assert!(granularity >= 2);
                reduced = true;
                break;
            }
            start = end;
            assert!(trial < usize::MAX);
            trial += 1;
        }
        assert!(trial <= MAX_CHUNK_TRIALS);
        if !reduced && (granularity >= current.len() || trial == MAX_CHUNK_TRIALS) {
            break;
        }
        if !reduced {
            assert!(granularity < usize::MAX / 2);
            granularity = (granularity * 2).min(current.len());
            assert!(granularity >= 2);
        }
        assert!(pass < usize::MAX);
        pass += 1;
    }
    assert!(pass <= MAX_SHRINK_PASSES);
    ShrinkResult {
        trace: current,
        attempts,
    }
}
