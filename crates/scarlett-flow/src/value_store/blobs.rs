use super::ValueStore;
use crate::ids::BlobId;
impl ValueStore {
    pub fn insert_blob(&mut self, bytes: impl AsRef<[u8]>) -> Result<BlobId, String> {
        let b = bytes.as_ref();
        self.charge(b.len())?;
        let id = BlobId::new(u32::try_from(self.blobs.len()).map_err(|_| "too many blobs")?);
        self.blobs.push(b.to_vec().into_boxed_slice());
        Ok(id)
    }
    pub fn blob(&self, id: BlobId) -> Result<&[u8], String> {
        self.blobs
            .get(id.as_usize())
            .map(|v| v.as_ref())
            .ok_or_else(|| "blob id out of bounds".into())
    }
}
