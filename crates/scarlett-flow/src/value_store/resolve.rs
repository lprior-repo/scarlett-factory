use super::ValueStore;
use crate::ids::{BlobId, ListId, ObjectId, SymbolId};
impl ValueStore {
    pub(crate) fn valid_value(&self, value: crate::value::SlotValue) -> bool {
        match value {
            crate::value::SlotValue::Symbol(id) => self.symbols.get(id.as_usize()).is_some(),
            crate::value::SlotValue::List(id) => self.lists.get(id.as_usize()).is_some(),
            crate::value::SlotValue::Object(id) => self.objects.get(id.as_usize()).is_some(),
            crate::value::SlotValue::Blob(id) => self.blobs.get(id.as_usize()).is_some(),
            _ => true,
        }
    }
    pub fn resolve_symbol(&self, id: SymbolId) -> Result<&str, String> {
        self.symbol(id)
    }
    pub fn resolve_list(&self, id: ListId) -> Result<&[crate::value::SlotValue], String> {
        self.list(id)
    }
    pub fn resolve_object(&self, id: ObjectId) -> Result<&[super::ObjectField], String> {
        self.object(id)
    }
    pub fn resolve_blob(&self, id: BlobId) -> Result<&[u8], String> {
        self.blob(id)
    }
}
