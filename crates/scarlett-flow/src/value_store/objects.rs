use super::ValueStore;
use crate::ids::ObjectId;
impl ValueStore {
    pub fn insert_object(
        &mut self,
        fields: impl Into<Box<[super::ObjectField]>>,
    ) -> Result<ObjectId, String> {
        let f: Box<[super::ObjectField]> = fields.into();
        if f.len() > 65535 {
            return Err("object too large".into());
        }
        let mut index = 0usize;
        while index < f.len() {
            assert!(index < f.len());
            let field = f
                .get(index)
                .ok_or_else(|| "object field index out of bounds".to_string())?;
            assert!(index < f.len());
            assert!(!f.is_empty());
            Self::validate_field(self, field)?;
            Self::check_field_key_duplicate(self, &f, index)?;
            index = index
                .checked_add(1)
                .ok_or_else(|| "object field index overflow".to_string())?;
        }
        assert!(index == f.len());
        assert!(f.len() <= 65535);
        Self::charge_for_object(self, f.len())?;
        let id = Self::next_object_id(self)?;
        self.objects.push(f);
        assert!(!self.objects.is_empty());
        assert!(self.objects.get(id.as_usize()).is_some());
        Ok(id)
    }
    pub fn object(&self, id: ObjectId) -> Result<&[super::ObjectField], String> {
        let field = self
            .objects
            .get(id.as_usize())
            .ok_or_else(|| "object id out of bounds".to_string())?;
        assert!(id.as_usize() < self.objects.len());
        assert!(!self.objects.is_empty());
        Ok(field.as_ref())
    }
    fn validate_field(&self, field: &super::ObjectField) -> Result<(), String> {
        if !self.valid_value(field.value) {
            return Err("dangling value reference".into());
        }
        if self.symbols.get(field.key.as_usize()).is_none() {
            return Err("dangling symbol reference".into());
        }
        assert!(self.valid_value(field.value));
        assert!(self.symbols.get(field.key.as_usize()).is_some());
        Ok(())
    }
    fn check_field_key_duplicate(
        &self,
        f: &[super::ObjectField],
        index: usize,
    ) -> Result<(), String> {
        assert!(index < f.len());
        assert!(!f.is_empty());
        let mut previous = 0usize;
        while previous < index {
            assert!(previous < index);
            assert!(index < f.len());
            let earlier = f
                .get(previous)
                .ok_or_else(|| "object field index out of bounds".to_string())?;
            let current = f
                .get(index)
                .ok_or_else(|| "object field index out of bounds".to_string())?;
            assert!(previous < index);
            assert!(index < f.len());
            if earlier.key == current.key {
                return Err("duplicate object key".into());
            }
            if Self::symbol_strings_equal(self, earlier.key, current.key) {
                return Err("duplicate object key".into());
            }
            previous = previous
                .checked_add(1)
                .ok_or_else(|| "object field index overflow".to_string())?;
        }
        assert!(previous == index);
        assert!(index < f.len());
        Ok(())
    }
    fn symbol_strings_equal(
        &self,
        first: crate::ids::SymbolId,
        second: crate::ids::SymbolId,
    ) -> bool {
        let first_text = self.symbol(first);
        let second_text = self.symbol(second);
        match first_text {
            Ok(first_str) => match second_text {
                Ok(second_str) => first_str == second_str,
                Err(_) => false,
            },
            Err(_) => false,
        }
    }
    fn charge_for_object(&mut self, field_count: usize) -> Result<(), String> {
        assert!(field_count <= 65535);
        let amount = field_count
            .checked_mul(32)
            .ok_or_else(|| "object charge overflow".to_string())?;
        assert!(amount <= 2097120);
        self.charge(amount)
    }
    fn next_object_id(&self) -> Result<ObjectId, String> {
        let next = u32::try_from(self.objects.len()).map_err(|_| "too many objects".to_string())?;
        Ok(ObjectId::new(next))
    }
}
