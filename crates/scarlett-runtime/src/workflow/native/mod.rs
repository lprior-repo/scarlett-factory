mod cursor;
pub mod slice;

use cursor::Cursor;
use serde_json::Value;

pub fn check(graph: &[Value]) -> Result<(), String> {
    scarlett_core::workflows::engine::validate_graph(graph)
}

#[derive(Debug)]
pub struct Machine {
    length: usize,
    cursor: Cursor,
}

impl Machine {
    pub fn start(graph: &[Value]) -> Result<Self, String> {
        check(graph)?;
        let cursor = Cursor::new(graph.len())
            .ok_or_else(|| "Workflow graph must contain 1..=512 commands.".to_owned())?;
        Ok(Self {
            length: graph.len(),
            cursor,
        })
    }

    pub fn next(&self) -> Result<Option<usize>, String> {
        Ok(self.cursor.next())
    }

    pub fn complete(&mut self, index: usize) -> Result<(), String> {
        if index >= self.length {
            return Err(format!("Command index {index} is out of range."));
        }
        if self.cursor.acknowledge(index) {
            Ok(())
        } else {
            Err(format!("Command index {index} is not ready."))
        }
    }

    pub fn replay(graph: &[Value], completed: &[usize]) -> Result<Self, String> {
        let mut machine = Self::start(graph)?;
        for &index in completed {
            machine.complete(index)?;
        }
        Ok(machine)
    }
}

#[cfg(test)]
mod tests {
    use super::Machine;
    use serde_json::json;

    fn graph(size: usize) -> Vec<serde_json::Value> {
        (0..size)
            .map(|index| json!({"type":"sleep", "id":format!("step-{index}"), "duration":0}))
            .collect()
    }

    #[test]
    fn replay_continues_at_first_uncompleted_command() {
        let graph = graph(3);
        let machine = Machine::replay(&graph, &[0, 1]).expect("replay prefix");
        assert_eq!(machine.next().expect("next command"), Some(2));
    }

    #[test]
    fn rejected_acknowledgement_preserves_continuation() {
        let graph = graph(2);
        let mut machine = Machine::start(&graph).expect("machine starts");
        assert!(machine.complete(1).is_err());
        assert_eq!(machine.next().expect("next command"), Some(0));
        machine.complete(0).expect("first command");
        assert_eq!(machine.next().expect("next command"), Some(1));
    }
}
