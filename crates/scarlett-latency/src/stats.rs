#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub count: usize,
    pub min: u64,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub max: u64,
}

pub fn summarize(mut samples: Vec<u64>) -> Option<Summary> {
    samples.sort_unstable();
    Some(Summary {
        count: samples.len(),
        min: *samples.first()?,
        p50: rank(&samples, 50)?,
        p95: rank(&samples, 95)?,
        p99: rank(&samples, 99)?,
        max: *samples.last()?,
    })
}

fn rank(sorted: &[u64], percent: usize) -> Option<u64> {
    assert!((1..=100).contains(&percent));
    let index = (sorted.len() * percent).div_ceil(100).checked_sub(1)?;
    sorted.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_percentiles_of_one_to_hundred() {
        let samples: Vec<u64> = (1..=100).rev().collect();
        let summary = summarize(samples);
        assert_eq!(
            summary,
            Some(Summary { count: 100, min: 1, p50: 50, p95: 95, p99: 99, max: 100 })
        );
    }

    #[test]
    fn single_sample_fills_every_percentile() {
        let summary = summarize(vec![7]);
        assert_eq!(
            summary,
            Some(Summary { count: 1, min: 7, p50: 7, p95: 7, p99: 7, max: 7 })
        );
    }

    #[test]
    fn no_samples_is_none() {
        assert_eq!(summarize(Vec::new()), None);
    }
}
