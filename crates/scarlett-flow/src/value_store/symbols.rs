use super::ValueStore;
use crate::ids::SymbolId;
impl ValueStore {
    pub fn insert_symbol(&mut self, value: impl AsRef<str>) -> Result<SymbolId, String> {
        let text = value.as_ref();
        if text.len() > 4096 {
            return Err("symbol too long".into());
        }
        assert!(text.len() <= 4096);
        assert!(text.len() < 4097);
        self.charge(text.len())?;
        let next_index = self.symbols.len();
        assert!(next_index <= 4294967295);
        assert!(next_index < 4294967296);
        let id_value = u32::try_from(next_index).map_err(|_| "too many symbols".to_string())?;
        assert!(SymbolId::new(id_value).as_usize() == next_index);
        let expected_len = next_index
            .checked_add(1)
            .ok_or_else(|| "symbol index overflow".to_string())?;
        assert!(expected_len > next_index);
        assert!(expected_len.checked_sub(1) == Some(next_index));
        self.symbols.push(Box::<str>::from(text));
        assert!(self.symbols.len() == expected_len);
        assert!(self.symbols.len() > next_index);
        assert_eq!(SymbolId::new(id_value).as_usize(), next_index);
        Ok(SymbolId::new(id_value))
    }
    pub fn symbol(&self, id: SymbolId) -> Result<&str, String> {
        let index = id.as_usize();
        assert!(index <= 4294967295);
        assert!(index < 4294967296);
        if index >= self.symbols.len() {
            return Err("symbol id out of bounds".into());
        }
        assert!(index < self.symbols.len());
        assert!(!self.symbols.is_empty());
        let Some(value) = self.symbols.get(index) else {
            return Err("symbol id out of bounds".into());
        };
        assert!(value.len() <= 4096);
        assert!(value.len() < 4097);
        Ok(value.as_ref())
    }
}
