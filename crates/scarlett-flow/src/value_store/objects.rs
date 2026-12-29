use super::ValueStore;
use crate::ids::ObjectId;
impl ValueStore {
    pub fn insert_object(
        &mut self,
        fields: impl Into<Box<[super::ObjectField]>>,
    ) -> Result<ObjectId, String> {
        let f = fields.into();
        if f.len() > 65535 {
            return Err("object too large".into());
        }
        for (i, field) in f.iter().enumerate() {
            if !self.valid_value(field.value) {
                return Err("dangling value reference".into());
            }
            if self.symbols.get(field.key.as_usize()).is_none() {
                return Err("dangling symbol reference".into());
            }
            if f[..i].iter().any(|old| {
                old.key == field.key || self.symbol(old.key).ok() == self.symbol(field.key).ok()
            }) {
                return Err("duplicate object key".into());
            }
        }
        self.charge(f.len().saturating_mul(32))?;
        let id = ObjectId::new(u32::try_from(self.objects.len()).map_err(|_| "too many objects")?);
        self.objects.push(f);
        Ok(id)
    }
    pub fn object(&self, id: ObjectId) -> Result<&[super::ObjectField], String> {
        self.objects
            .get(id.as_usize())
            .map(|v| v.as_ref())
            .ok_or_else(|| "object id out of bounds".into())
    }
}
