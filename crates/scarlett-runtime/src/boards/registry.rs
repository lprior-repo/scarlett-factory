use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use scarlett_core::board_engine::intake_routes::{IntakeRoute, ends_in_catch_all, places_arrivals};

use crate::boards::board::Board;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardRegistry {
    boards: Vec<Rc<Board>>,
}

impl BoardRegistry {
    pub fn of(boards: Vec<Rc<Board>>) -> Result<Self, String> {
        for (index, board) in boards.iter().enumerate() {
            let Some(previous) = boards.get(..index) else {
                continue;
            };
            if previous.iter().any(|seen| seen.id() == board.id()) {
                return Err(format!(
                    "ScarlettFactory: duplicate board id '{}' in 'boards'.",
                    board.id()
                ));
            }
        }
        Ok(Self { boards })
    }

    pub fn get(&self, id: &str) -> Option<&Rc<Board>> {
        self.boards.iter().find(|board| board.id() == id)
    }

    pub fn has(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.boards.is_empty()
    }

    pub fn values(&self) -> impl Iterator<Item = &Rc<Board>> {
        self.boards.iter()
    }
}

#[derive(Debug, Default)]
pub struct Registry {
    boards: HashMap<String, Board>,
    keys: Vec<String>,
}

impl Registry {
    pub fn new(boards: impl IntoIterator<Item = Board>) -> Self {
        let mut registry = Self::default();
        for board in boards {
            let key = board.id().to_string();
            if !registry.boards.contains_key(&key) {
                registry.keys.push(key.clone());
            }
            registry.boards.insert(key, board);
        }
        registry
    }

    pub fn get(&self, key: &str) -> Option<&Board> {
        self.boards.get(key)
    }

    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    pub fn boards(&self) -> &HashMap<String, Board> {
        &self.boards
    }
}

pub fn intake_target(registry: &Registry) -> Option<&Board> {
    registry
        .get("work")
        .or_else(|| registry.keys().first().and_then(|key| registry.get(key)))
}

pub fn derive_intake_order(routes: &[IntakeRoute], board_keys: &[String]) -> Vec<String> {
    let known: HashSet<&str> = board_keys.iter().map(String::as_str).collect();
    let mut order: Vec<String> = Vec::new();
    for route in routes {
        let key = route.target.board_key.as_str();
        if places_arrivals(route) && known.contains(key) && !order.iter().any(|k| k == key) {
            order.push(key.to_string());
        }
    }
    for key in board_keys {
        if !order.contains(key) {
            order.push(key.clone());
        }
    }
    order
}

pub fn reconcile_intake_order(
    stored: &[String],
    board_keys: &[String],
    routes: &[IntakeRoute],
) -> Vec<String> {
    let known: HashSet<&str> = board_keys.iter().map(String::as_str).collect();
    let mut order: Vec<String> = Vec::new();
    for (index, key) in stored.iter().enumerate() {
        let first = stored.iter().position(|other| other == key) == Some(index);
        if known.contains(key.as_str()) && first {
            order.push(key.clone());
        }
    }
    for key in board_keys {
        if order.contains(key) {
            continue;
        }
        match order
            .iter()
            .position(|other| ends_in_catch_all(routes, other))
        {
            Some(at) => order.insert(at, key.clone()),
            None => order.push(key.clone()),
        }
    }
    order
}
