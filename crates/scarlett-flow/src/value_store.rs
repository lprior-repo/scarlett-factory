#![forbid(unsafe_code)]

mod blobs;
mod insert;
mod lists;
mod objects;
mod resolve;
mod symbols;
mod usage;

use crate::ids::SymbolId;
use crate::value::{SlotValue, Taint};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectField {
    pub key: SymbolId,
    pub value: SlotValue,
    pub taint: Taint,
}

impl ObjectField {
    pub const fn clean(key: SymbolId, value: SlotValue) -> Self {
        Self {
            key,
            value,
            taint: Taint::Clean,
        }
    }

    pub const fn with_taint(key: SymbolId, value: SlotValue, taint: Taint) -> Self {
        Self { key, value, taint }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueStore {
    pub(crate) symbols: Vec<Box<str>>,
    pub(crate) lists: Vec<Box<[SlotValue]>>,
    pub(crate) list_taints: Vec<Box<[Taint]>>,
    pub(crate) objects: Vec<Box<[ObjectField]>>,
    pub(crate) blobs: Vec<Box<[u8]>>,
    pub(crate) max_bytes: usize,
    pub(crate) used: usize,
}

impl ValueStore {
    #[must_use]
    pub fn new(max_bytes: usize) -> Self {
        Self {
            symbols: Vec::new(),
            lists: Vec::new(),
            list_taints: Vec::new(),
            objects: Vec::new(),
            blobs: Vec::new(),
            max_bytes,
            used: 0,
        }
    }

    #[must_use]
    pub const fn used_bytes(&self) -> usize {
        self.used
    }

    pub fn insert_json(
        &mut self,
        value: &serde_json::Value,
    ) -> Result<crate::value::SlotCell, String> {
        assert!(self.used <= self.max_bytes);
        let symbols = self.symbols.len();
        let lists = self.lists.len();
        let list_taints = self.list_taints.len();
        let objects = self.objects.len();
        let blobs = self.blobs.len();
        let used = self.used;
        match self.insert_json_value(value) {
            Ok(slot) => Ok(crate::value::SlotCell::value(slot, Taint::Clean)),
            Err(error) => {
                self.symbols.truncate(symbols);
                self.lists.truncate(lists);
                self.list_taints.truncate(list_taints);
                self.objects.truncate(objects);
                self.blobs.truncate(blobs);
                self.used = used;
                Err(error)
            }
        }
    }

    fn insert_json_value(&mut self, value: &serde_json::Value) -> Result<SlotValue, String> {
        self.insert_json_depth(value, 0)
    }

    fn insert_json_depth(
        &mut self,
        value: &serde_json::Value,
        depth: usize,
    ) -> Result<SlotValue, String> {
        if depth >= 256 {
            return Err("value depth limit exceeded".to_string());
        }
        assert!(depth < 256);
        match value {
            serde_json::Value::Null => Ok(SlotValue::Null),
            serde_json::Value::Bool(v) => Ok(SlotValue::Bool(*v)),
            serde_json::Value::Number(v) => v
                .as_i64()
                .map(SlotValue::I64)
                .or_else(|| {
                    v.as_u64()
                        .and_then(|n| i64::try_from(n).ok())
                        .map(SlotValue::I64)
                })
                .or_else(|| {
                    v.as_f64()
                        .and_then(|n| crate::value::FiniteF64::new(n).ok())
                        .map(SlotValue::F64)
                })
                .ok_or_else(|| "number is not finite or representable".to_string()),
            serde_json::Value::String(v) => self.insert_symbol(v.as_str()).map(SlotValue::Symbol),
            serde_json::Value::Array(v) => {
                let values = v
                    .iter()
                    .map(|item| self.insert_json_depth(item, depth + 1))
                    .collect::<Result<Vec<_>, _>>()?;
                self.insert_list(values.into_boxed_slice())
                    .map(SlotValue::List)
            }
            serde_json::Value::Object(v) => self.insert_json_object(v, depth),
        }
    }

    fn insert_json_object(
        &mut self,
        object: &serde_json::Map<String, serde_json::Value>,
        depth: usize,
    ) -> Result<SlotValue, String> {
        let mut fields = Vec::new();
        fields
            .try_reserve(object.len())
            .map_err(|_| "allocation failed".to_string())?;
        for (key, value) in object {
            if Self::has_duplicate_key(self, &fields, key.as_str()) {
                return Err("duplicate object key".to_string());
            }
            let symbol = self.insert_symbol(key.as_str())?;
            let value = self.insert_json_depth(value, depth + 1)?;
            fields.push(ObjectField::clean(symbol, value));
        }
        self.insert_object(fields.into_boxed_slice())
            .map(SlotValue::Object)
    }

    fn has_duplicate_key(&self, fields: &[ObjectField], key: &str) -> bool {
        fields
            .iter()
            .any(|field| self.symbol(field.key).ok() == Some(key))
    }

    pub fn to_json(&self, cell: &crate::value::SlotCell) -> Result<serde_json::Value, String> {
        let Some(taint) = cell.taint() else {
            return Err("slot is empty".to_string());
        };
        if crate::value::carries_secret(taint) {
            return Err("secret-tainted value cannot be serialized".to_string());
        }
        let Some(value) = cell.value_ref() else {
            return Err("slot is empty".to_string());
        };
        let mut budget = 0usize;
        assert!(budget == 0);
        assert!(budget <= 262_144);
        self.to_json_value_depth(*value, Taint::Clean, 0, &mut budget)
    }

    fn to_json_value_depth(
        &self,
        value: SlotValue,
        taint: Taint,
        depth: usize,
        budget: &mut usize,
    ) -> Result<serde_json::Value, String> {
        if depth >= 256 {
            return Err("value depth limit exceeded".to_string());
        }
        assert!(depth < 256);
        assert!(*budget <= 262_144);
        if crate::value::carries_secret(taint) {
            return Err("secret-tainted value cannot be serialized".to_string());
        }
        *budget = budget
            .checked_add(1)
            .ok_or_else(|| "output limit exceeded".to_string())?;
        if *budget > 262_144 {
            return Err("output limit exceeded".to_string());
        }
        match value {
            SlotValue::Null => Ok(serde_json::Value::Null),
            SlotValue::Bool(v) => Ok(serde_json::Value::Bool(v)),
            SlotValue::I64(v) => Ok(serde_json::Value::Number(v.into())),
            SlotValue::F64(v) => serde_json::Number::from_f64(v.get())
                .map(serde_json::Value::Number)
                .ok_or_else(|| "non-finite number".to_string()),
            SlotValue::Symbol(id) => {
                let s = self.symbol(id)?;
                *budget = budget
                    .checked_add(s.len())
                    .ok_or_else(|| "output limit exceeded".to_string())?;
                Ok(serde_json::Value::String(s.to_string()))
            }
            SlotValue::Blob(id) => {
                let bytes = self.blob(id)?;
                let s = std::str::from_utf8(bytes)
                    .map_err(|_| "blob is not valid UTF-8".to_string())?;
                *budget = budget
                    .checked_add(s.len())
                    .ok_or_else(|| "output limit exceeded".to_string())?;
                Ok(serde_json::Value::String(s.to_string()))
            }
            SlotValue::List(id) => self
                .list(id)?
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let t = self
                        .list_taints
                        .get(id.as_usize())
                        .and_then(|x| x.get(i))
                        .copied()
                        .ok_or_else(|| "list taint missing".to_string())?;
                    self.to_json_value_depth(*v, t, depth + 1, budget)
                })
                .collect::<Result<Vec<_>, _>>()
                .map(serde_json::Value::Array),
            SlotValue::Object(id) => {
                let mut out = serde_json::Map::new();
                for field in self.object(id)? {
                    let key = self.symbol(field.key)?.to_string();
                    let val =
                        self.to_json_value_depth(field.value, field.taint, depth + 1, budget)?;
                    out.insert(key, val);
                }
                Ok(serde_json::Value::Object(out))
            }
        }
    }
}
