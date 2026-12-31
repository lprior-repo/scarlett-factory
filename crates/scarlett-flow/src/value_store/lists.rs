use super::ValueStore;
use crate::ids::ListId;
use crate::value::{SlotValue, Taint};
impl ValueStore {
    pub fn insert_list(&mut self, values: impl Into<Box<[SlotValue]>>) -> Result<ListId, String> {
        let v = values.into();
        if v.len() > 65535 {
            return Err("list too long".into());
        }
        if v.iter().any(|x| !self.valid_value(*x)) {
            return Err("dangling value reference".into());
        }
        self.charge(v.len().saturating_mul(16))?;
        let id = ListId::new(u32::try_from(self.lists.len()).map_err(|_| "too many lists")?);
        let n = v.len();
        self.lists.push(v);
        self.list_taints
            .push(vec![Taint::Clean; n].into_boxed_slice());
        Ok(id)
    }
    pub fn insert_cells(
        &mut self,
        cells: impl Into<Box<[crate::value::SlotCell]>>,
    ) -> Result<ListId, String> {
        let cells = cells.into();
        let values = cells
            .iter()
            .map(|cell| {
                cell.value_ref()
                    .copied()
                    .ok_or_else(|| "empty list cell".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let id = self.insert_list(values.into_boxed_slice())?;
        if let Some(taints) = self.list_taints.get_mut(id.as_usize()) {
            for (target, cell) in taints.iter_mut().zip(cells.iter()) {
                *target = cell.taint().unwrap_or(Taint::Clean);
            }
        }
        Ok(id)
    }

    pub fn list(&self, id: ListId) -> Result<&[SlotValue], String> {
        self.lists
            .get(id.as_usize())
            .map(|v| v.as_ref())
            .ok_or_else(|| "list id out of bounds".into())
    }
    pub fn list_item(&self, id: ListId, index: u32) -> Result<SlotValue, String> {
        self.list(id)?
            .get(usize::try_from(index).map_err(|_| "index out of bounds")?)
            .copied()
            .ok_or_else(|| "index out of bounds".into())
    }
}
