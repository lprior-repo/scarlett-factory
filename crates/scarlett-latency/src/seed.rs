pub struct Seed(u64);

impl Seed {
    pub fn new(value: u64) -> Self {
        Self(value | 1)
    }

    pub fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_gives_the_same_sequence() {
        let mut first = Seed::new(42);
        let mut second = Seed::new(42);
        let left: Vec<u64> = (0..4).map(|_| first.next()).collect();
        let right: Vec<u64> = (0..4).map(|_| second.next()).collect();
        assert_eq!(left, right);
        assert_ne!(left.first(), left.get(1));
    }
}
