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

    pub fn restricted(self, active: &BTreeSet<String>) -> Result<TurnTools, FactoryError> {
        self.for_turn(Some(&active.iter().cloned().collect::<Vec<_>>()))
    }

    pub fn for_turn(self, active: Option<&[String]>) -> Result<TurnTools, FactoryError> {
        let (selected, available): (Vec<Tool>, Vec<String>) = match active {
            Some(names) => (
                self.tools
                    .into_iter()
                    .filter(|tool| names.contains(&tool.name))
                    .collect(),
                names.to_vec(),
            ),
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
