use super::ValueStore;
use crate::ids::BlobId;
impl ValueStore {
    pub fn insert_blob(&mut self, bytes: impl AsRef<[u8]>) -> Result<BlobId, String> {
        let bytes_ref = bytes.as_ref();
        let count = self.blobs.len();
        self.charge(bytes_ref.len())?;
        let id_value = u32::try_from(count).map_err(|_| "too many blobs".to_owned())?;
        let id = BlobId::new(id_value);
        self.blobs.push(bytes_ref.to_vec().into_boxed_slice());
        assert!(self.blobs.len() == count + 1);
        assert!(self.blobs.len() > count);
        Ok(id)
    }
    pub fn blob(&self, id: BlobId) -> Result<&[u8], String> {
        let index = id.as_usize();
        assert!(index < usize::MAX);
        let slice = self
            .blobs
            .get(index)
            .ok_or_else(|| "blob id out of bounds".to_owned())?;
        assert!(self.blobs.len() > index);
        Ok(slice.as_ref())
    }
}
