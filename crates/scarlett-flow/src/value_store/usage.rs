use super::ValueStore;
impl ValueStore {
    pub fn capacity(&self) -> usize {
        self.max_bytes
    }
}
