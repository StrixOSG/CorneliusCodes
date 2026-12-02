//! Cornelius: the Battlesnake API types and their brain.
//!
//! * [`logic`] answers the Battlesnake API calls.
//! * [`sim`] is a fast copy of the game rules, used to look ahead.
//! * [`search`] looks several turns ahead with that copy of the rules.

use rocket::serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub mod logic;
pub mod search;
pub mod sim;

#[derive(Clone, Deserialize, Serialize, Debug)]
pub struct Battlesnake {
    pub body: Vec<Coord>,
    pub head: Coord,
    pub health: i32,
    pub id: String,
    pub latency: String,
    pub length: i32,
    pub name: String,

    // Used in non-standard game modes
    pub shout: Option<String>,
    pub squad: Option<String>,
}

impl Default for Battlesnake {
    fn default() -> Battlesnake {
        Self {
            body: Vec::<Coord>::default(),
            head: Coord::default(),
            health: 100,
            id: "CorneliusCodes".to_string(),
            latency: String::default(),
            length: 4,
            name: "CorneliusCodes".to_string(),

            // Used in non-standard game modes
            shout: Option::<String>::default(),
            squad: Option::<String>::default(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize, Debug, Default)]
pub struct Board {
    pub food: Vec<Coord>,
    pub hazards: Vec<Coord>,
    pub height: i32,
    pub snakes: Vec<Battlesnake>,
    pub width: i32,
}

#[derive(Copy, Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Coord {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Deserialize, Serialize, Debug, Default)]
pub struct Game {
    pub id: String,
    pub ruleset: HashMap<String, Value>,
    pub timeout: u32,
}

#[derive(Deserialize, Serialize, Debug)]
pub struct GameState {
    pub board: Board,
    pub game: Game,
    pub turn: u32,
    pub you: Battlesnake,
}
