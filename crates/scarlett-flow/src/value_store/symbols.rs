use super::ValueStore;
use crate::ids::SymbolId;
impl ValueStore {
    pub fn insert_symbol(&mut self, value: impl AsRef<str>) -> Result<SymbolId, String> {
        let s = value.as_ref();
        if s.len() > 4096 {
            return Err("symbol too long".into());
        }
        self.charge(s.len())?;
        let id = SymbolId::new(u32::try_from(self.symbols.len()).map_err(|_| "too many symbols")?);
        self.symbols.push(s.into());
        Ok(id)
    }
    pub fn symbol(&self, id: SymbolId) -> Result<&str, String> {
        self.symbols
            .get(id.as_usize())
            .map(|v| v.as_ref())
            .ok_or_else(|| "symbol id out of bounds".into())
    }
}
