//! The project's boards as intake sees them, and the intake order over them: the port of the
//! `registry` map and of `deriveIntakeOrder` and `reconcileIntakeOrder` in
//! `@mastra/factory`'s factory-contract.

use std::collections::{HashMap, HashSet};

use factory_board_engine::intake_routes::{IntakeRoute, ends_in_catch_all, places_arrivals};

use crate::board::Board;

/// A project's boards by key, with their keys in registration order (the sidebar order).
#[derive(Debug, Default)]
pub struct Registry {
    boards: HashMap<String, Board>,
    keys: Vec<String>,
}

impl Registry {
    /// Registers `boards` in the order given. A repeated key keeps its first position and the
    /// later board, as a JavaScript `Map` does.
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

    /// The board keys, in registration order.
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    /// The boards by key, for the semantics helpers that take the whole map.
    pub fn boards(&self) -> &HashMap<String, Board> {
        &self.boards
    }
}

/// `intakeTarget`: the board that takes an arrival no route takes, `work` when installed, else
/// the first registered board.
pub fn intake_target(registry: &Registry) -> Option<&Board> {
    registry
        .get("work")
        .or_else(|| registry.keys().first().and_then(|key| registry.get(key)))
}

/// The intake order an existing project starts with: boards by the position of their first
/// enabled placing route in `routes`, then boards with none, in `board_keys` order.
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

/// The stored order brought up to date with the project's boards: deleted boards leave it, and a
/// board missing from it goes just above the first board whose list ends in an enabled
/// catch-all, so it stays reachable; last when no board has one.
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
