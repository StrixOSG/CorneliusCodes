//! Replays a real game turn by turn: shows the board, the move a snake made,
//! and what Cornelius's search thinks of that position now.
//!
//! Download a game first (public API, no login needed):
//!
//! ```text
//! G=<game id from the replay URL>
//! curl -s https://engine.battlesnake.com/games/$G > game.json
//! curl -s "https://engine.battlesnake.com/games/$G/frames?offset=0&limit=100" > frames_0.json
//! # ...more pages with offset=100, 200, ... until Count < 100, then join the
//! # "Frames" arrays of every page into one JSON array in frames.json
//! cargo run --release --example replay -- game.json frames.json strixcore 400 424
//! ```
//!
//! Arguments: game file, frames file, snake name, first turn, last turn, and
//! optionally `--budget MS` (default 300, the live budget the game ran with).

use std::collections::HashMap;
use std::time::Duration;

use cornelius_codes::search;
use cornelius_codes::sim::{Ctx, Rules, State};
use cornelius_codes::{Battlesnake, Board, Coord, Game};
use serde_json::{json, Value};

fn coord(v: &Value) -> Coord {
    Coord {
        x: v["X"].as_i64().unwrap_or(0) as i32,
        y: v["Y"].as_i64().unwrap_or(0) as i32,
    }
}

fn coords(v: &Value) -> Vec<Coord> {
    v.as_array()
        .map(|a| a.iter().map(coord).collect())
        .unwrap_or_default()
}

/// Whether the snake is still on the board in frame `turn`.
fn alive(snake: &Value, turn: u64) -> bool {
    snake["Death"].is_null() || snake["Death"]["Turn"].as_u64().map_or(true, |t| t > turn)
}

fn direction(from: Coord, to: Coord) -> &'static str {
    match (to.x - from.x, to.y - from.y) {
        (1, _) | (i32::MIN..=-2, _) => "right",
        (-1, _) | (2..=i32::MAX, _) => "left",
        (_, 1) | (_, i32::MIN..=-2) => "up",
        _ => "down",
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 5 {
        eprintln!("usage: replay <game.json> <frames.json> <snake name> <first turn> <last turn> [--budget MS]");
        std::process::exit(1);
    }
    let game_json: Value = serde_json::from_str(&std::fs::read_to_string(&args[0]).unwrap()).unwrap();
    let frames: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let name = &args[2];
    let first: u64 = args[3].parse().unwrap();
    let last: u64 = args[4].parse().unwrap();
    let budget = args
        .iter()
        .position(|a| a == "--budget")
        .and_then(|i| args.get(i + 1))
        .map_or(300, |v| v.parse().unwrap());
    // One line per turn instead of the board.
    let brief = args.iter().any(|a| a == "--brief");

    let g = &game_json["Game"];
    let width = g["Width"].as_i64().unwrap() as i32;
    let height = g["Height"].as_i64().unwrap() as i32;
    let ruleset_name = g["Ruleset"]["name"].as_str().unwrap_or("standard").to_string();
    let damage: i64 = g["Ruleset"]["damagePerTurn"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or(14);
    let game = Game {
        id: g["ID"].as_str().unwrap_or("").to_string(),
        ruleset: HashMap::from([
            ("name".to_string(), json!(ruleset_name)),
            ("settings".to_string(), json!({ "hazardDamagePerTurn": damage })),
        ]),
        timeout: g["SnakeTimeout"].as_u64().unwrap_or(500) as u32,
    };

    for frame in &frames {
        let turn = frame["Turn"].as_u64().unwrap();
        if turn < first || turn > last {
            continue;
        }
        let snakes: Vec<&Value> = frame["Snakes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| alive(s, turn))
            .collect();
        let me = match snakes.iter().find(|s| s["Name"].as_str() == Some(name.as_str())) {
            Some(s) => *s,
            None => {
                println!("T{}: {} is not on the board", turn, name);
                continue;
            }
        };

        let board = Board {
            width,
            height,
            food: coords(&frame["Food"]),
            hazards: coords(&frame["Hazards"]),
            snakes: snakes
                .iter()
                .map(|s| {
                    let body = coords(&s["Body"]);
                    Battlesnake {
                        head: body[0],
                        length: body.len() as i32,
                        body,
                        health: s["Health"].as_i64().unwrap_or(0) as i32,
                        id: s["ID"].as_str().unwrap_or("").to_string(),
                        name: s["Name"].as_str().unwrap_or("").to_string(),
                        latency: s["Latency"].as_str().unwrap_or("0").to_string(),
                        shout: Some(String::new()),
                        squad: Some(String::new()),
                    }
                })
                .collect(),
        };
        let you = board
            .snakes
            .iter()
            .find(|s| &s.name == name)
            .unwrap()
            .clone();

        // What it actually did: where its head is in the next frame.
        let actual = frames
            .iter()
            .find(|f| f["Turn"].as_u64() == Some(turn + 1))
            .and_then(|f| {
                f["Snakes"]
                    .as_array()?
                    .iter()
                    .find(|s| s["Name"].as_str() == Some(name.as_str()))
            })
            .map(|s| direction(you.head, coord(&s["Body"][0])))
            .unwrap_or("?");

        if brief {
            let rules = Rules::from_game(&game);
            let ctx = Ctx::new(width, height, rules, &board.hazards);
            let state = State::from_board(&ctx, &board, &you.id).unwrap();
            let lengths: Vec<String> = board
                .snakes
                .iter()
                .map(|s| format!("{}:{}", &s.name[..s.name.len().min(8)], s.length))
                .collect();
            match search::search(&ctx, &state, Duration::from_millis(budget)) {
                Some(o) => println!(
                    "T{:<4} actual {:<5} search {:<5} score {:>12.0} depth {:>2}  hp {:>3}  [{}]",
                    turn,
                    actual,
                    o.best.name(),
                    o.score,
                    o.depth,
                    you.health,
                    lengths.join(" ")
                ),
                None => println!("T{:<4} actual {:<5} every move fatal", turn, actual),
            }
            continue;
        }

        // Board, top row first. Letters: snakes in frame order (capital = head).
        println!("\n=== T{}  actual: {}  latency {}ms", turn, actual, me["Latency"].as_str().unwrap_or("?"));
        for y in (0..height).rev() {
            let mut row = String::new();
            for x in 0..width {
                let c = Coord { x, y };
                let mut ch = if board.food.contains(&c) {
                    '*'
                } else if board.hazards.contains(&c) {
                    '~'
                } else {
                    '.'
                };
                for (k, s) in board.snakes.iter().enumerate() {
                    if s.head == c {
                        ch = (b'A' + k as u8) as char;
                    } else if s.body.contains(&c) && ch == '.' || ch == '*' && s.body.contains(&c) {
                        ch = (b'a' + k as u8) as char;
                    }
                }
                row.push(ch);
                row.push(' ');
            }
            println!("  {}", row);
        }
        for (k, s) in board.snakes.iter().enumerate() {
            println!(
                "  {} {}: length {} health {}",
                (b'A' + k as u8) as char,
                s.name,
                s.length,
                s.health
            );
        }

        let rules = Rules::from_game(&game);
        let ctx = Ctx::new(width, height, rules, &board.hazards);
        let state = State::from_board(&ctx, &board, &you.id).unwrap();
        match search::search(&ctx, &state, Duration::from_millis(budget)) {
            Some(o) => {
                let scores: Vec<String> = o
                    .scores
                    .iter()
                    .map(|(d, s)| format!("{}={:.0}", d.name(), s))
                    .collect();
                println!(
                    "  search now: {} (depth {}, {} nodes) [{}]",
                    o.best.name(),
                    o.depth,
                    o.nodes,
                    scores.join(" ")
                );
            }
            None => println!("  search now: every move is fatal"),
        }
    }
}
