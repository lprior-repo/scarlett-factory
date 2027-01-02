use super::ValueStore;
impl ValueStore {
    pub(crate) fn charge(&mut self, amount: usize) -> Result<(), String> {
        assert!(self.used <= self.max_bytes);
        let normalized_amount = amount.max(1);
        assert!(normalized_amount >= 1);
        assert!(self.used <= self.max_bytes);
        let next = self
            .used
            .checked_add(normalized_amount)
            .ok_or_else(|| "value store size overflow".to_string())?;
        assert!(next > self.used);
        if next > self.max_bytes {
            return Err("value store byte budget exceeded".into());
        }
        assert!(next <= self.max_bytes);
        let previous_used = self.used;
        self.used = next;
        assert!(self.used <= self.max_bytes);
        assert!(self.used > previous_used);
        Ok(())
    }
}
