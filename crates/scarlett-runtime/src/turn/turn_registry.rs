use std::collections::BTreeSet;

use crate::turn::FactoryError;
use crate::turn::turn_tools::{Tool, ToolSet, tool_set};

pub struct Registry {
    tools: Vec<Tool>,
}

pub struct TurnTools {
    pub set: ToolSet,
    pub available: Vec<String>,
}

impl Registry {
    pub fn new(tools: Vec<Tool>) -> Result<Self, FactoryError> {
        let mut seen = BTreeSet::new();
        for tool in &tools {
            if tool.name.is_empty() {
                return Err(FactoryError::new("tool name must not be empty"));
            }
            if !seen.insert(tool.name.as_str()) {
                return Err(FactoryError::new(format!(
                    "tool {} is registered twice",
                    tool.name
                )));
            }
        }
        Ok(Self { tools })
    }

    pub fn for_turn(self, active: Option<&[String]>) -> Result<TurnTools, FactoryError> {
        let (selected, available): (Vec<Tool>, Vec<String>) = match active {
            Some(names) => selected_turn(self.tools, names),
            None => {
                let available = self.tools.iter().map(|tool| tool.name.clone()).collect();
                (self.tools, available)
            }
        };
        Ok(TurnTools {
            set: tool_set(selected)?,
            available,
        })
    }
}

fn selected_turn(tools: Vec<Tool>, names: &[String]) -> (Vec<Tool>, Vec<String>) {
    let selected: Vec<Tool> = tools
        .into_iter()
        .filter(|tool| names.contains(&tool.name))
        .collect();
    let mut available: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        if selected.iter().any(|tool| &tool.name == name) && !available.contains(name) {
            available.push(name.clone());
        }
    }
    (selected, available)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::turn_tools::{ToolFuture, ToolHandler};

    struct NullHandler;

    impl ToolHandler for NullHandler {
        fn call(&self, _input: serde_json::Value) -> ToolFuture {
            Box::pin(async move { Ok(serde_json::Value::Null) })
        }
    }

    fn tool(name: &str) -> Tool {
        Tool {
            name: name.to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
            handler: Box::new(NullHandler),
        }
    }

    #[test]
    fn stale_and_duplicate_active_names_never_reach_available() {
        let turn = Registry::new(vec![tool("read"), tool("write_file")])
            .unwrap()
            .for_turn(Some(&[
                "read".to_owned(),
                "grep".to_owned(),
                "read".to_owned(),
            ]))
            .unwrap();
        assert_eq!(turn.available, vec!["read".to_owned()]);
        assert!(turn.set.contains("read"));
        assert!(!turn.set.contains("grep"));
    }

    #[test]
    fn without_active_list_available_covers_every_registered_tool() {
        let turn = Registry::new(vec![tool("read"), tool("write_file")])
            .unwrap()
            .for_turn(None)
            .unwrap();
        assert_eq!(
            turn.available,
            vec!["read".to_owned(), "write_file".to_owned()]
        );
    }
}
