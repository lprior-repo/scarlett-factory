use super::ValueStore;
impl ValueStore {
    pub(crate) fn charge(&mut self, amount: usize) -> Result<(), String> {
        let amount = amount.max(1);
        let next = self
            .used
            .checked_add(amount)
            .ok_or_else(|| "value store size overflow".to_string())?;
        if next > self.max_bytes {
            return Err("value store byte budget exceeded".into());
        }
        self.used = next;
        Ok(())
    }
}
