use super::ValueStore;
use crate::ids::ListId;
use crate::value::{SlotValue, Taint};
const MAX_LIST_LEN: usize = 65535;
const BYTES_PER_VALUE: usize = 16;
impl ValueStore {
    pub fn insert_list(&mut self, values: impl Into<Box<[SlotValue]>>) -> Result<ListId, String> {
        assert!(self.lists.len() == self.list_taints.len());
        let values: Box<[SlotValue]> = values.into();
        if values.len() > MAX_LIST_LEN {
            return Err("list too long".to_string());
        }
        let mut index = 0usize;
        while index < values.len() {
            assert!(index < values.len());
            let Some(value) = values.get(index).copied() else {
                return Err("list value missing".to_string());
            };
            if !self.valid_value(value) {
                return Err("dangling value reference".to_string());
            }
            index = index
                .checked_add(1)
                .ok_or_else(|| "list index overflow".to_string())?;
        }
        assert!(index == values.len());
        let bytes = values
            .len()
            .checked_mul(BYTES_PER_VALUE)
            .ok_or_else(|| "list byte count overflow".to_string())?;
        assert!(bytes <= MAX_LIST_LEN * BYTES_PER_VALUE);
        self.charge(bytes)?;
        assert!(self.lists.len() == self.list_taints.len());
        let id =
            ListId::new(u32::try_from(self.lists.len()).map_err(|_| "too many lists".to_string())?);
        assert!(id.as_usize() == self.lists.len());
        self.lists.push(values);
        let Some(last) = self.lists.last() else {
            return Err("list missing after insert".to_string());
        };
        assert!(last.len() <= MAX_LIST_LEN);
        let last_len = last.len();
        let mut taints = Vec::with_capacity(last_len);
        let mut index = 0usize;
        while index < last_len {
            assert!(index < last_len);
            taints.push(Taint::Clean);
            index = index
                .checked_add(1)
                .ok_or_else(|| "list taint index overflow".to_string())?;
        }
        assert!(taints.len() == last_len);
        self.list_taints.push(taints.into_boxed_slice());
        assert!(self.lists.len() == self.list_taints.len());
        assert!(!self.list_taints.is_empty());
        Ok(id)
    }
    pub fn insert_cells(
        &mut self,
        cells: impl Into<Box<[crate::value::SlotCell]>>,
    ) -> Result<ListId, String> {
        assert!(self.lists.len() == self.list_taints.len());
        let cells: Box<[crate::value::SlotCell]> = cells.into();
        let mut values: Vec<SlotValue> = Vec::with_capacity(cells.len());
        let mut index = 0usize;
        while index < cells.len() {
            assert!(index < cells.len());
            let Some(cell) = cells.get(index) else {
                return Err("list cell missing".to_string());
            };
            let Some(value) = cell.value_ref().copied() else {
                return Err("empty list cell".to_string());
            };
            values.push(value);
            index = index
                .checked_add(1)
                .ok_or_else(|| "list cell index overflow".to_string())?;
        }
        assert!(values.len() == cells.len());
        let id = self.insert_list(values.into_boxed_slice())?;
        assert!(self.lists.len() == self.list_taints.len());
        assert!(!self.lists.is_empty());
        let Some(taints) = self.list_taints.get_mut(id.as_usize()) else {
            return Err("list taint missing".to_string());
        };
        assert!(taints.len() == cells.len());
        let mut index = 0usize;
        while index < taints.len() {
            assert!(index < taints.len());
            let Some(target) = taints.get_mut(index) else {
                return Err("list taint slot missing".to_string());
            };
            assert!(*target == Taint::Clean);
            let Some(cell) = cells.get(index) else {
                return Err("list cell missing".to_string());
            };
            *target = match cell.taint() {
                Some(taint) => taint,
                None => Taint::Clean,
            };
            index = index
                .checked_add(1)
                .ok_or_else(|| "list taint index overflow".to_string())?;
        }
        assert!(index == taints.len());
        Ok(id)
    }
    pub fn list(&self, id: ListId) -> Result<&[SlotValue], String> {
        assert!(self.lists.len() == self.list_taints.len());
        let Some(list) = self.lists.get(id.as_usize()) else {
            return Err("list id out of bounds".to_string());
        };
        Ok(list.as_ref())
    }
    pub fn list_item(&self, id: ListId, index: u32) -> Result<SlotValue, String> {
        assert!(self.lists.len() == self.list_taints.len());
        let list = self.list(id)?;
        let index = match usize::try_from(index) {
            Ok(index) => index,
            Err(_) => return Err("index out of bounds".to_string()),
        };
        let Some(item) = list.get(index).copied() else {
            return Err("index out of bounds".to_string());
        };
        assert!(index < list.len());
        Ok(item)
    }
}
