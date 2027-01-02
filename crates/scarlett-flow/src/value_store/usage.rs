use super::ValueStore;
impl ValueStore {
    pub fn capacity(&self) -> usize {
        let result = self.max_bytes;
        assert_eq!(result, self.max_bytes);
        result
    }
}
