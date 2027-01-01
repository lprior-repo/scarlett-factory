use super::ValueStore;
use crate::ids::{BlobId, ListId, ObjectId, SymbolId};

impl ValueStore {
    pub(crate) fn valid_value(&self, value: crate::value::SlotValue) -> bool {
        let result = match value {
            crate::value::SlotValue::Null => true,
            crate::value::SlotValue::Bool(_) => true,
            crate::value::SlotValue::I64(_) => true,
            crate::value::SlotValue::F64(_) => true,
            crate::value::SlotValue::Symbol(id) => self.symbols.get(id.as_usize()).is_some(),
            crate::value::SlotValue::List(id) => self.lists.get(id.as_usize()).is_some(),
            crate::value::SlotValue::Object(id) => self.objects.get(id.as_usize()).is_some(),
            crate::value::SlotValue::Blob(id) => self.blobs.get(id.as_usize()).is_some(),
        };
        match value {
            crate::value::SlotValue::Null => assert!(result),
            crate::value::SlotValue::Bool(_) => assert!(result),
            crate::value::SlotValue::I64(_) => assert!(result),
            crate::value::SlotValue::F64(_) => assert!(result),
            crate::value::SlotValue::Symbol(id) => {
                assert_eq!(result, self.symbols.get(id.as_usize()).is_some());
            }
            crate::value::SlotValue::List(id) => {
                assert_eq!(result, self.lists.get(id.as_usize()).is_some());
            }
            crate::value::SlotValue::Object(id) => {
                assert_eq!(result, self.objects.get(id.as_usize()).is_some());
            }
            crate::value::SlotValue::Blob(id) => {
                assert_eq!(result, self.blobs.get(id.as_usize()).is_some());
            }
        }
        result
    }

    pub fn resolve_symbol(&self, id: SymbolId) -> Result<&str, String> {
        let result = self.symbol(id);
        assert_eq!(result.is_ok(), id.as_usize() < self.symbols.len());
        assert_eq!(result.is_ok(), self.symbols.get(id.as_usize()).is_some());
        result
    }

    pub fn resolve_list(&self, id: ListId) -> Result<&[crate::value::SlotValue], String> {
        let result = self.list(id);
        assert_eq!(result.is_ok(), id.as_usize() < self.lists.len());
        assert_eq!(result.is_ok(), self.lists.get(id.as_usize()).is_some());
        result
    }

    pub fn resolve_object(&self, id: ObjectId) -> Result<&[super::ObjectField], String> {
        let result = self.object(id);
        assert_eq!(result.is_ok(), id.as_usize() < self.objects.len());
        assert_eq!(result.is_ok(), self.objects.get(id.as_usize()).is_some());
        result
    }

    pub fn resolve_blob(&self, id: BlobId) -> Result<&[u8], String> {
        let result = self.blob(id);
        assert_eq!(result.is_ok(), id.as_usize() < self.blobs.len());
        assert_eq!(result.is_ok(), self.blobs.get(id.as_usize()).is_some());
        result
    }
}
