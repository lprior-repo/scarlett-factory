//! The tools an agent has, and the subset a turn may call. The registry keeps
//! registration order; a turn's `activeTools` allowlist selects from it. The
//! provider is offered the selected tools in registration order, while the
//! not-found answer lists the allowlist as given, as the original does.

use std::collections::BTreeSet;

use crate::FactoryError;
use crate::turn_tools::{Tool, ToolSet, tool_set};

/// Every tool an agent has, in registration order.
pub struct Registry {
    tools: Vec<Tool>,
}

/// The tools one turn may call.
pub struct TurnTools {
    /// The tools offered to the provider and run on a call, in registration order.
    pub set: ToolSet,
    /// The names the not-found answer lists: the allowlist as given, or every
    /// registered name when the turn has no allowlist.
    pub available: Vec<String>,
}

impl Registry {
    /// Fails on an empty name or a name registered twice.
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

    /// The tools for one turn. `active` is the agent's `activeTools` allowlist;
    /// `None` offers every registered tool.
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
