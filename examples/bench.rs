//! Search speed benchmark: searches fixed positions to a fixed depth and
//! reports time and positions per second.
//!
//! ```text
//! cargo run --release --example bench
//! ```
//!
//! The chosen moves and scores must not change when the search is only made
//! faster: compare them before and after.

use std::time::{Duration, Instant};

use cornelius_codes::search::search_limited;
use cornelius_codes::sim::{Ctx, Rules, Snake, State};
use cornelius_codes::Coord;

struct Position {
    name: &'static str,
    depth: u32,
    hazards: Vec<Coord>,
    snakes: Vec<Vec<(i32, i32)>>,
    food: Vec<(i32, i32)>,
}

fn positions() -> Vec<Position> {
    let mut border = Vec::new();
    for y in 0..11 {
        for x in 0..11 {
            if x <= 1 || y >= 9 {
                border.push(Coord { x, y });
            }
        }
    }
    let four = vec![
        vec![(5, 5), (5, 4), (5, 3), (4, 3), (3, 3), (3, 4)],
        vec![(7, 7), (7, 8), (8, 8), (9, 8), (9, 7), (9, 6), (9, 5)],
        vec![(2, 8), (2, 9), (3, 9), (4, 9), (5, 9)],
        vec![(8, 2), (8, 1), (7, 1), (6, 1), (5, 1), (4, 1)],
    ];
    vec![
        Position {
            name: "duel start",
            depth: 7,
            hazards: vec![],
            snakes: vec![vec![(1, 1); 3], vec![(9, 9); 3]],
            food: vec![(0, 2), (8, 10), (5, 5)],
        },
        Position {
            name: "duel midgame",
            depth: 7,
            hazards: vec![],
            snakes: vec![
                vec![(3, 5), (3, 4), (3, 3), (2, 3), (1, 3), (1, 4), (1, 5), (1, 6)],
                vec![(7, 6), (7, 7), (7, 8), (8, 8), (9, 8), (9, 7), (9, 6), (9, 5), (9, 4)],
            ],
            food: vec![(5, 5), (8, 2), (2, 9)],
        },
        Position {
            name: "four snakes",
            depth: 6,
            hazards: vec![],
            snakes: four.clone(),
            food: vec![(5, 7), (1, 1), (9, 10)],
        },
        Position {
            name: "royale",
            depth: 6,
            hazards: border,
            snakes: four,
            food: vec![(5, 7), (1, 1), (9, 10)],
        },
    ]
}

fn main() {
    let rounds = 3;
    let mut total_nodes = 0u64;
    let mut total_time = Duration::ZERO;
    for p in positions() {
        let ctx = Ctx::new(
            11,
            11,
            Rules {
                wrapped: false,
                constrictor: false,
                hazard_damage: 14,
                royale: false,
            },
            &p.hazards,
        );
        let cell = |(x, y): (i32, i32)| ctx.cell(Coord { x, y }).unwrap();
        let state = State {
            snakes: p
                .snakes
                .iter()
                .map(|body| Snake {
                    body: body.iter().map(|&c| cell(c)).collect(),
                    health: 80,
                    alive: true,
                })
                .collect(),
            food: p.food.iter().map(|&f| cell(f)).collect(),
        };

        let mut fastest = Duration::MAX;
        let mut outcome = None;
        for _ in 0..rounds {
            let started = Instant::now();
            let o = search_limited(&ctx, &state, Duration::from_secs(600), p.depth).unwrap();
            fastest = fastest.min(started.elapsed());
            outcome = Some(o);
        }
        let o = outcome.unwrap();
        total_nodes += o.nodes;
        total_time += fastest;
        let scores: Vec<String> = o
            .scores
            .iter()
            .map(|(d, s)| format!("{}={:.1}", d.name(), s))
            .collect();
        println!(
            "{:<13} depth {} best {:<5} nodes {:>9} {:>8.1}ms {:>7.0}k nodes/s  [{}]",
            p.name,
            o.depth,
            o.best.name(),
            o.nodes,
            fastest.as_secs_f64() * 1000.0,
            o.nodes as f64 / fastest.as_secs_f64() / 1000.0,
            scores.join(" ")
        );
    }
    println!(
        "total: {} nodes in {:.1}ms ({:.0}k nodes/s)",
        total_nodes,
        total_time.as_secs_f64() * 1000.0,
        total_nodes as f64 / total_time.as_secs_f64() / 1000.0
    );

    // How far ahead each position is searched in a live turn's budget.
    println!("\nturns looked ahead within a 300ms budget:");
    for p in positions() {
        let ctx = Ctx::new(
            11,
            11,
            Rules {
                wrapped: false,
                constrictor: false,
                hazard_damage: 14,
                royale: false,
            },
            &p.hazards,
        );
        let cell = |(x, y): (i32, i32)| ctx.cell(Coord { x, y }).unwrap();
        let state = State {
            snakes: p
                .snakes
                .iter()
                .map(|body| Snake {
                    body: body.iter().map(|&c| cell(c)).collect(),
                    health: 80,
                    alive: true,
                })
                .collect(),
            food: p.food.iter().map(|&f| cell(f)).collect(),
        };
        let started = Instant::now();
        let o = cornelius_codes::search::search(&ctx, &state, Duration::from_millis(300)).unwrap();
        println!(
            "{:<13} depth {:>2} in {:>5.1}ms, best {}",
            p.name,
            o.depth,
            started.elapsed().as_secs_f64() * 1000.0,
            o.best.name()
        );
    }
}
