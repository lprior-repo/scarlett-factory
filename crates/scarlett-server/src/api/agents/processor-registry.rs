use std::{collections::HashMap, sync::Arc};
use serde_json::Value;

pub(in crate::units) trait Processor: Send + Sync {
    fn run(&self, config: &Value, messages: &mut Value) -> Result<(), ()>;
}

#[derive(Default)]
pub(in crate::units) struct ProcessorRegistry {
    providers: HashMap<String, Arc<dyn Processor>>,
}

impl ProcessorRegistry {
    pub(in crate::units) fn builtins() -> Self {
        let mut registry = Self::default();
        registry.register("personal-data-filter", Arc::new(PersonalData));
        registry
    }

    pub(in crate::units) fn register(&mut self, name: &str, processor: Arc<dyn Processor>) {
        self.providers.insert(name.to_owned(), processor);
    }

    pub(in crate::units) fn resolve(&self, name: &str) -> Option<&dyn Processor> {
        self.providers.get(name).map(AsRef::as_ref)
    }

    pub(in crate::units) fn catalog(&self) -> serde_json::Value {
        let mut providers = serde_json::Map::new();
        for name in self.providers.keys() {
            providers.insert(name.clone(), serde_json::json!({"id":name,"name":name,"phases":["input","inputStep"],"isWorkflow":false,"agentIds":[],"configurations":[]}));
        }
        serde_json::Value::Object(providers)
    }
}

struct PersonalData;

impl Processor for PersonalData {
    fn run(&self, config: &Value, messages: &mut Value) -> Result<(), ()> {
        super::agent_generate::personal_data::process(config, messages)
    }
}
