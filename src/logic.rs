//! Cornelius's brain.
//!
//! Every turn Cornelius looks several turns ahead with [`crate::search`],
//! using most of the game's time budget. If that can't produce a move (every
//! move is certainly fatal), they fall back to the one-move-ahead scoring below,
//! [`greedy_move`], which is also the baseline the local arena measures against.
//!
//! The one-move-ahead scoring tries each of the four moves and scores the
//! position it leads to. A move that certainly kills them scores `DEATH`; every
//! other move is scored on:
//!
//! * **Head-to-heads**: a square an equal or longer snake could also move into
//!   is very dangerous; one a shorter snake could move into is a chance to kill.
//! * **Room to live**: a flood fill from the new head that knows when each body
//!   segment will move out of the way. Fewer squares than Cornelius is long
//!   means they are probably walking into a trap.
//! * **Territory**: every snake races outward at once, and Cornelius counts the
//!   squares they would reach first. More territory for Cornelius and less for
//!   the others is what wins long games.
//! * **Food**: wanted more when hungry or not longer than the other snakes,
//!   and only food Cornelius can reach before anyone else counts fully.
//! * **Hazards**: hazard sauce costs health, so it costs more when health is low.

use std::env;
use std::time::{Duration, Instant};

use log::info;
use rocket::serde::json::Json;
use serde_json::{json, Value};

use crate::search;
use crate::sim::{Ctx, Rules, State};
use crate::{Battlesnake, Board, Coord, Game};

/// Time kept back from the game's timeout for the network round trip and
/// for the server being busy, in milliseconds. Override with
/// `CORNELIUS_RESERVE_MS`. With 200, live replies reached about 450 ms of the
/// 500 ms timeout; with 300 the typical reply was 200-300 ms but a one-off
/// spike still timed out. 150 ms of thinking still beat the one-move-ahead
/// Cornelius in 97% of arena duels, so the extra headroom costs little.
const DEFAULT_RESERVE_MS: u64 = 350;
/// Never think for less than this, however short the timeout.
const MIN_BUDGET_MS: u64 = 20;

const MOVES: [(&str, i32, i32); 4] = [
    ("up", 0, 1),
    ("down", 0, -1),
    ("left", -1, 0),
    ("right", 1, 0),
];

/// Score of a move that certainly loses the game.
const DEATH: f64 = -1_000_000_000.0;
/// A body segment that never moves away (constrictor tails).
const NEVER: u32 = u32::MAX;

/// Moving next to the head of a longer snake: if they pick the same square, we die.
const HEAD_TO_HEAD_LOSS: f64 = -500_000.0;
/// Moving next to the head of an equal snake: if they pick the same square, we both die.
const HEAD_TO_HEAD_TIE: f64 = -300_000.0;
/// Fewer reachable squares than our length: probably trapped.
const TRAPPED: f64 = -100_000.0;
/// Food is too far away to reach before starving.
const STARVING: f64 = -50_000.0;
/// Moving next to the head of a shorter snake: they might panic into us.
const HEAD_TO_HEAD_WIN: f64 = 25.0;

pub fn get_info() -> Json<Value> {
    info!("INFO");
    Json(json!({
        "apiversion": "1",
        "author": "strixos",
        "color": "#f5bf42",
        "head": "top-hat",
        "tail": "coffee",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

pub fn start(game: &Game, _turn: &u32, _board: &Board, _me: &Battlesnake) {
    info!("{} START", game.id);
}

pub fn end(game: &Game, _turn: &u32, _board: &Board, _me: &Battlesnake) {
    info!("{} END", game.id);
}

/// How long to think this turn: the game's timeout minus a reserve.
pub fn move_budget(timeout_ms: u32) -> Duration {
    let reserve = env::var("CORNELIUS_RESERVE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_RESERVE_MS);
    let timeout = if timeout_ms == 0 { 500 } else { timeout_ms as u64 };
    Duration::from_millis(timeout.saturating_sub(reserve).max(MIN_BUDGET_MS))
}

pub fn get_move(game: &Game, turn: &u32, board: &Board, me: &Battlesnake) -> &'static str {
    get_move_within(game, turn, board, me, move_budget(game.timeout))
}

/// Chooses a move by looking ahead for at most `budget`.
pub fn get_move_within(
    game: &Game,
    turn: &u32,
    board: &Board,
    me: &Battlesnake,
    budget: Duration,
) -> &'static str {
    let started = Instant::now();
    let rules = Rules::from_game(game);
    let ctx = Ctx::new(board.width, board.height, rules, &board.hazards);
    let outcome = State::from_board(&ctx, board, &me.id)
        .and_then(|state| search::search(&ctx, &state, budget));

    match outcome {
        Some(outcome) => {
            let scores: Vec<String> = outcome
                .scores
                .iter()
                .map(|(d, s)| format!("{}={:.0}", d.name(), s))
                .collect();
            info!(
                "{} T{} MOVE {} depth={} nodes={} {}ms ({})",
                game.id,
                turn,
                outcome.best.name(),
                outcome.depth,
                outcome.nodes,
                started.elapsed().as_millis(),
                scores.join(" ")
            );
            outcome.best.name()
        }
        None => {
            let chosen = greedy_move(game, turn, board, me);
            info!("{} T{} MOVE {} (no safe move; one-move fallback)", game.id, turn, chosen);
            chosen
        }
    }
}

/// Chooses a move by looking one move ahead.
pub fn greedy_move(game: &Game, turn: &u32, board: &Board, me: &Battlesnake) -> &'static str {
    let rules = Rules::from_game(game);
    let analysis = Analysis::new(rules, board, me);

    let mut best = MOVES[0].0;
    let mut best_score = f64::NEG_INFINITY;
    let mut scores = Vec::with_capacity(MOVES.len());

    for &(name, dx, dy) in MOVES.iter() {
        let target = analysis.grid.step(me.head, dx, dy);
        let score = analysis.evaluate(target);
        scores.push(format!("{}={:.0}", name, score));
        if score > best_score {
            best_score = score;
            best = name;
        }
    }

    log::debug!("{} T{} GREEDY {} ({})", game.id, turn, best, scores.join(" "));
    best
}

struct Grid {
    width: i32,
    height: i32,
    wrapped: bool,
}

impl Grid {
    fn cells(&self) -> usize {
        (self.width * self.height).max(0) as usize
    }

    fn contains(&self, c: Coord) -> bool {
        c.x >= 0 && c.y >= 0 && c.x < self.width && c.y < self.height
    }

    fn index(&self, c: Coord) -> usize {
        (c.y * self.width + c.x) as usize
    }

    fn coord(&self, index: usize) -> Coord {
        let index = index as i32;
        Coord {
            x: index % self.width,
            y: index / self.width,
        }
    }

    /// The square one step away, or `None` if that is off the board.
    fn step(&self, c: Coord, dx: i32, dy: i32) -> Option<Coord> {
        let mut next = Coord {
            x: c.x + dx,
            y: c.y + dy,
        };
        if self.wrapped {
            next.x = next.x.rem_euclid(self.width);
            next.y = next.y.rem_euclid(self.height);
        }
        if self.contains(next) {
            Some(next)
        } else {
            None
        }
    }

    fn neighbours(&self, c: Coord) -> impl Iterator<Item = Coord> + '_ {
        MOVES
            .iter()
            .filter_map(move |&(_, dx, dy)| self.step(c, dx, dy))
    }

    fn adjacent(&self, a: Coord, b: Coord) -> bool {
        self.neighbours(a).any(|n| n == b)
    }
}

/// Everything Cornelius knows about the board this turn.
struct Analysis<'a> {
    grid: Grid,
    rules: Rules,
    me: &'a Battlesnake,
    opponents: Vec<&'a Battlesnake>,
    /// For each square, how many turns until it is empty (0 = empty now).
    /// Cornelius's own body is left out: it depends on whether they eat.
    others_free_at: Vec<u32>,
    /// Number of hazards stacked on each square.
    hazards: Vec<i32>,
    food: Vec<bool>,
    any_food: bool,
}

impl<'a> Analysis<'a> {
    fn new(rules: Rules, board: &'a Board, me: &'a Battlesnake) -> Analysis<'a> {
        let grid = Grid {
            width: board.width,
            height: board.height,
            wrapped: rules.wrapped,
        };
        let cells = grid.cells();

        let opponents: Vec<&Battlesnake> =
            board.snakes.iter().filter(|s| s.id != me.id).collect();

        let mut others_free_at = vec![0; cells];
        for snake in &opponents {
            mark_body(&grid, &rules, snake, false, &mut others_free_at);
        }

        let mut hazards = vec![0; cells];
        for &h in board.hazards.iter().filter(|&&h| grid.contains(h)) {
            hazards[grid.index(h)] += 1;
        }

        let mut food = vec![false; cells];
        for &f in board.food.iter().filter(|&&f| grid.contains(f)) {
            food[grid.index(f)] = true;
        }

        Analysis {
            grid,
            rules,
            me,
            opponents,
            others_free_at,
            hazards,
            any_food: food.iter().any(|&f| f),
            food,
        }
    }

    /// Turns until each square is empty, if Cornelius does (or doesn't) eat this turn.
    fn free_at(&self, i_eat: bool) -> Vec<u32> {
        let mut free_at = self.others_free_at.clone();
        mark_body(&self.grid, &self.rules, self.me, i_eat, &mut free_at);
        free_at
    }

    fn longest_opponent(&self) -> i32 {
        self.opponents.iter().map(|s| s.length).max().unwrap_or(0)
    }

    /// Score for moving Cornelius's head to `target` (`None` means off the board).
    fn evaluate(&self, target: Option<Coord>) -> f64 {
        let target = match target {
            Some(t) => t,
            None => return DEATH - 1.0,
        };
        let me = self.me;
        let index = self.grid.index(target);
        let eats = self.food[index];
        let free_at = self.free_at(eats);

        // Something is still in that square after this turn's move.
        if free_at[index] > 1 {
            return DEATH;
        }

        let health = if eats {
            100
        } else {
            me.health - 1 - self.rules.hazard_damage * self.hazards[index]
        };
        if health <= 0 {
            return DEATH;
        }
        let length = me.length + eats as i32;

        let mut score = 0.0;

        // Head-to-heads. Lengths are compared before eating: if the other snake
        // also arrives on this square, they eat the same food.
        for opponent in &self.opponents {
            if self.grid.adjacent(opponent.head, target) {
                score += if opponent.length > me.length {
                    HEAD_TO_HEAD_LOSS
                } else if opponent.length == me.length {
                    HEAD_TO_HEAD_TIE
                } else {
                    HEAD_TO_HEAD_WIN
                };
            }
        }

        // Room to live.
        let fill = self.flood_fill(target, &free_at);
        if (fill.space as i32) < length {
            score += TRAPPED + 1_000.0 * fill.space as f64;
        }

        // Territory: who gets where first.
        let race = self.territory(target, length, &free_at);
        score += race.mine;
        score -= if self.opponents.len() == 1 {
            0.5 * race.others
        } else {
            0.15 * race.others
        };

        // Food.
        if !self.rules.constrictor && self.any_food {
            let hunger = self.hunger(health, length);
            let (distance, contested) = match (race.my_food, fill.food) {
                (Some(d), _) => (d, false),
                (None, Some(d)) => (d, true),
                (None, None) => (u32::MAX, true),
            };
            if distance != u32::MAX {
                let mut value = hunger / (1.0 + distance as f64);
                if contested {
                    value *= 0.4;
                }
                score += value;
            }
            // Can we still make it to food before running out of health?
            let starving = match fill.food {
                _ if eats => false,
                Some(d) => d as i32 >= health,
                // No food reachable from here yet; it may open up later.
                None => health < 25,
            };
            if starving {
                score += STARVING;
            }
        }

        // Hazards cost more the less health there is to spare.
        if !eats && self.hazards[index] > 0 {
            let damage = (self.rules.hazard_damage * self.hazards[index]) as f64;
            score -= damage * 2.0 * (100.0 / health as f64);
        }

        score
    }

    /// How much Cornelius wants food right now.
    fn hunger(&self, health: i32, length: i32) -> f64 {
        let mut hunger: f64 = 5.0;
        if length <= self.longest_opponent() + 1 {
            hunger = 40.0;
        }
        if health < 50 {
            hunger = hunger.max(60.0);
        }
        if health < 25 {
            hunger = 150.0;
        }
        hunger
    }

    /// Squares reachable from `start` (where the head arrives after one turn),
    /// counting body segments as gone once they have had time to move away.
    fn flood_fill(&self, start: Coord, free_at: &[u32]) -> Fill {
        let mut seen = vec![false; self.grid.cells()];
        let mut queue = std::collections::VecDeque::new();
        let start_index = self.grid.index(start);
        seen[start_index] = true;
        queue.push_back((start, 1u32));

        let mut space = 1;
        let mut food = if self.food[start_index] { Some(0) } else { None };

        while let Some((cell, turn)) = queue.pop_front() {
            for next in self.grid.neighbours(cell) {
                let i = self.grid.index(next);
                if seen[i] || free_at[i] > turn + 1 {
                    continue;
                }
                seen[i] = true;
                space += 1;
                if food.is_none() && self.food[i] {
                    food = Some(turn);
                }
                queue.push_back((next, turn + 1));
            }
        }

        Fill { space, food }
    }

    /// All snakes race outwards at the same time. Squares reached first by one
    /// snake belong to it; squares reached at the same time go to the longer
    /// snake, or nobody if they are the same length.
    fn territory(&self, my_head: Coord, my_length: i32, free_at: &[u32]) -> Territory {
        const UNCLAIMED: i32 = -1;
        const CONTESTED: i32 = -2;

        let cells = self.grid.cells();
        let mut owner = vec![UNCLAIMED; cells];
        let mut reached_at = vec![u32::MAX; cells];

        // Snake 0 is Cornelius (already one move ahead); 1.. are opponents.
        let mut lengths = vec![my_length];
        lengths.extend(self.opponents.iter().map(|s| s.length));

        let mut frontier: Vec<(Coord, usize)> = Vec::new();
        for (k, opponent) in self.opponents.iter().enumerate() {
            if self.grid.contains(opponent.head) {
                let i = self.grid.index(opponent.head);
                owner[i] = k as i32 + 1;
                reached_at[i] = 0;
                frontier.push((opponent.head, k + 1));
            }
        }

        // Per-turn claims: best claimant so far and whether it is tied.
        let mut claim: Vec<Option<(usize, bool)>> = vec![None; cells];
        let mut touched: Vec<usize> = Vec::new();
        let mut turn = 0u32;

        while !frontier.is_empty() || turn == 0 {
            turn += 1;
            let mut claims: Vec<(usize, usize)> = Vec::new();
            for &(cell, k) in &frontier {
                for next in self.grid.neighbours(cell) {
                    let i = self.grid.index(next);
                    if owner[i] == UNCLAIMED && free_at[i] <= turn {
                        claims.push((i, k));
                    }
                }
            }
            if turn == 1 {
                claims.push((self.grid.index(my_head), 0));
            }

            for (i, k) in claims {
                claim[i] = match claim[i] {
                    None => {
                        touched.push(i);
                        Some((k, false))
                    }
                    Some((best, tied)) if best == k => Some((best, tied)),
                    Some((best, tied)) => {
                        if lengths[k] > lengths[best] {
                            Some((k, false))
                        } else if lengths[k] == lengths[best] {
                            Some((best, true))
                        } else {
                            Some((best, tied))
                        }
                    }
                };
            }

            frontier.clear();
            for i in touched.drain(..) {
                let (k, tied) = claim[i].take().expect("touched squares have a claim");
                reached_at[i] = turn;
                if tied {
                    owner[i] = CONTESTED;
                } else {
                    owner[i] = k as i32;
                    frontier.push((self.grid.coord(i), k));
                }
            }
        }

        let mut result = Territory {
            mine: 0.0,
            others: 0.0,
            my_food: None,
        };
        for i in 0..cells {
            if owner[i] < 0 {
                continue;
            }
            // Hazard squares are worth less: living there costs health.
            let value = if self.hazards[i] > 0 { 0.25 } else { 1.0 };
            if owner[i] == 0 {
                result.mine += value;
                if self.food[i] {
                    let distance = reached_at[i] - 1;
                    if result.my_food.map_or(true, |d| distance < d) {
                        result.my_food = Some(distance);
                    }
                }
            } else {
                result.others += value;
            }
        }
        result
    }
}

struct Fill {
    /// Squares reachable, including the one moved into.
    space: usize,
    /// Turns from the moved-into square to the nearest reachable food.
    food: Option<u32>,
}

struct Territory {
    mine: f64,
    others: f64,
    /// Turns from the moved-into square to the nearest food Cornelius gets to first.
    my_food: Option<u32>,
}

/// Records when each square of `snake`'s body will be empty.
///
/// Segment `i` (head is 0) of a snake with `n` segments is gone after `n - i`
/// moves. A snake that eats keeps its tail for an extra turn, which delays every
/// segment except the current tail by one. Constrictor tails never move.
fn mark_body(grid: &Grid, rules: &Rules, snake: &Battlesnake, eats: bool, free_at: &mut [u32]) {
    let n = snake.body.len();
    for (i, &part) in snake.body.iter().enumerate() {
        if !grid.contains(part) {
            continue;
        }
        let turns = if rules.constrictor {
            NEVER
        } else if eats && i + 1 < n {
            (n - i + 1) as u32
        } else {
            (n - i) as u32
        };
        let index = grid.index(part);
        free_at[index] = free_at[index].max(turns);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn snake(id: &str, body: &[(i32, i32)], health: i32) -> Battlesnake {
        let body: Vec<Coord> = body.iter().map(|&(x, y)| Coord { x, y }).collect();
        Battlesnake {
            head: body[0],
            length: body.len() as i32,
            body,
            health,
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        }
    }

    fn coords(list: &[(i32, i32)]) -> Vec<Coord> {
        list.iter().map(|&(x, y)| Coord { x, y }).collect()
    }

    fn board(size: i32, snakes: Vec<Battlesnake>, food: &[(i32, i32)], hazards: &[(i32, i32)]) -> Board {
        Board {
            width: size,
            height: size,
            snakes,
            food: coords(food),
            hazards: coords(hazards),
        }
    }

    fn game(name: &str) -> Game {
        let mut ruleset = HashMap::new();
        ruleset.insert("name".to_string(), json!(name));
        ruleset.insert("settings".to_string(), json!({ "hazardDamagePerTurn": 14 }));
        Game {
            id: "test".to_string(),
            ruleset,
            timeout: 500,
        }
    }

    /// The one-move-ahead choice.
    fn choose(mode: &str, board: &Board) -> &'static str {
        let me = board.snakes[0].clone();
        greedy_move(&game(mode), &1, board, &me)
    }

    /// The look-ahead choice, as the server makes it.
    fn search_choice(mode: &str, board: &Board) -> &'static str {
        let me = board.snakes[0].clone();
        get_move_within(&game(mode), &1, board, &me, Duration::from_millis(100))
    }

    /// The scenarios the one-move-ahead scoring passes, played by the search.
    #[test]
    fn search_passes_the_same_scenarios() {
        let b = board(11, vec![snake("me", &[(0, 0), (1, 0), (2, 0)], 100)], &[], &[]);
        assert_eq!(search_choice("standard", &b), "up");

        let b = board(11, vec![snake("me", &[(5, 5), (5, 6), (5, 7)], 100)], &[], &[]);
        assert_ne!(search_choice("standard", &b), "up");

        let b = board(2, vec![snake("me", &[(0, 0), (0, 1), (1, 1), (1, 0)], 100)], &[], &[]);
        assert_eq!(search_choice("standard", &b), "right");

        let b = board(
            11,
            vec![
                snake("me", &[(5, 5), (5, 4), (5, 3)], 10),
                snake("other", &[(9, 9), (9, 8), (9, 7)], 100),
            ],
            &[(2, 5)],
            &[],
        );
        assert_eq!(search_choice("standard", &b), "left");

        let b = board(
            11,
            vec![
                snake("me", &[(2, 1), (3, 1), (4, 1), (5, 1), (6, 1), (7, 1)], 100),
                snake("a", &[(0, 2), (1, 2), (1, 3), (1, 4), (1, 5)], 100),
                snake("b", &[(2, 0), (3, 0), (4, 0), (5, 0), (6, 0)], 100),
            ],
            &[],
            &[],
        );
        assert_eq!(search_choice("standard", &b), "up");

        let b = board(
            11,
            vec![
                snake("me", &[(5, 5), (5, 4), (5, 3)], 20),
                snake("other", &[(9, 9), (9, 8), (9, 7)], 100),
            ],
            &[(5, 9)],
            &[(4, 5), (5, 6)],
        );
        assert_eq!(search_choice("royale", &b), "right");

        for mode in ["standard", "royale"] {
            let b = board(
                11,
                vec![
                    snake("me", &[(1, 1), (1, 1), (1, 1)], 100),
                    snake("a", &[(9, 9), (9, 9), (9, 9)], 100),
                    snake("b", &[(1, 9), (1, 9), (1, 9)], 100),
                    snake("c", &[(9, 1), (9, 1), (9, 1)], 100),
                ],
                &[(5, 5)],
                &[],
            );
            let chosen = search_choice(mode, &b);
            assert!(chosen == "up" || chosen == "right", "{} chose {}", mode, chosen);
        }
    }

    #[test]
    fn budget_leaves_room_for_the_network() {
        assert_eq!(move_budget(500), Duration::from_millis(150));
        assert_eq!(move_budget(100), Duration::from_millis(MIN_BUDGET_MS));
    }

    #[test]
    fn reads_the_ruleset() {
        let rules = Rules::from_game(&game("wrapped_constrictor"));
        assert!(rules.wrapped);
        assert!(rules.constrictor);
        assert_eq!(rules.hazard_damage, 14);

        let rules = Rules::from_game(&game("standard"));
        assert!(!rules.wrapped);
        assert!(!rules.constrictor);
        assert!(!rules.royale);

        assert!(Rules::from_game(&game("royale")).royale);
    }

    #[test]
    fn stays_on_the_board_in_a_corner() {
        let b = board(11, vec![snake("me", &[(0, 0), (1, 0), (2, 0)], 100)], &[], &[]);
        assert_eq!(choose("standard", &b), "up");
    }

    #[test]
    fn handles_stacked_bodies_on_turn_zero() {
        for mode in ["standard", "royale", "constrictor"] {
            let b = board(
                11,
                vec![
                    snake("me", &[(1, 1), (1, 1), (1, 1)], 100),
                    snake("a", &[(9, 9), (9, 9), (9, 9)], 100),
                    snake("b", &[(1, 9), (1, 9), (1, 9)], 100),
                    snake("c", &[(9, 1), (9, 1), (9, 1)], 100),
                ],
                &[(5, 5)],
                &[],
            );
            let chosen = choose(mode, &b);
            assert!(chosen == "up" || chosen == "right", "{} chose {}", mode, chosen);
        }
    }

    #[test]
    fn never_turns_into_own_neck() {
        let b = board(11, vec![snake("me", &[(5, 5), (5, 6), (5, 7)], 100)], &[], &[]);
        assert_ne!(choose("standard", &b), "up");
    }

    #[test]
    fn can_chase_own_tail() {
        // 2x2 board, completely full: the only way out is where the tail is leaving.
        let b = board(2, vec![snake("me", &[(0, 0), (0, 1), (1, 1), (1, 0)], 100)], &[], &[]);
        assert_eq!(choose("standard", &b), "right");
    }

    #[test]
    fn constrictor_tails_stay_put() {
        let b = board(2, vec![snake("me", &[(0, 0), (0, 1), (1, 1), (1, 0)], 100)], &[], &[]);
        let me = &b.snakes[0];
        let analysis = Analysis::new(Rules::from_game(&game("constrictor")), &b, me);
        assert_eq!(analysis.evaluate(Some(Coord { x: 1, y: 0 })), DEATH);
    }

    #[test]
    fn eating_keeps_the_tail_for_a_turn() {
        let b = board(11, vec![snake("me", &[(5, 5), (5, 4), (5, 3)], 100)], &[], &[]);
        let me = &b.snakes[0];
        let analysis = Analysis::new(Rules::from_game(&game("standard")), &b, me);
        let tail = analysis.grid.index(Coord { x: 5, y: 3 });
        let neck = analysis.grid.index(Coord { x: 5, y: 4 });
        assert_eq!(analysis.free_at(false)[tail], 1);
        assert_eq!(analysis.free_at(true)[tail], 1);
        assert_eq!(analysis.free_at(false)[neck], 2);
        assert_eq!(analysis.free_at(true)[neck], 3);
    }

    #[test]
    fn wrapped_edges_are_not_walls() {
        let b = board(11, vec![snake("me", &[(0, 5), (1, 5), (2, 5)], 100)], &[], &[]);
        let me = &b.snakes[0];
        let analysis = Analysis::new(Rules::from_game(&game("wrapped")), &b, me);
        let target = analysis.grid.step(me.head, -1, 0);
        assert_eq!(target, Some(Coord { x: 10, y: 5 }));
        assert!(analysis.evaluate(target) > DEATH);
    }

    #[test]
    fn avoids_head_to_head_with_a_longer_snake() {
        let b = board(
            11,
            vec![
                snake("me", &[(5, 5), (5, 4), (5, 3)], 100),
                snake("big", &[(5, 7), (5, 8), (5, 9), (5, 10), (6, 10)], 100),
            ],
            &[],
            &[],
        );
        assert_ne!(choose("standard", &b), "up");
    }

    #[test]
    fn goes_for_food_when_hungry() {
        let b = board(
            11,
            vec![
                snake("me", &[(5, 5), (5, 4), (5, 3)], 10),
                snake("other", &[(9, 9), (9, 8), (9, 7)], 100),
            ],
            &[(2, 5)],
            &[],
        );
        assert_eq!(choose("standard", &b), "left");
    }

    #[test]
    fn avoids_a_dead_end() {
        // Moving left leads into a four-square pocket in the corner, too small
        // for a six-long Cornelius. Up is wide open; down is another snake's head.
        let b = board(
            11,
            vec![
                snake("me", &[(2, 1), (3, 1), (4, 1), (5, 1), (6, 1), (7, 1)], 100),
                snake("a", &[(0, 2), (1, 2), (1, 3), (1, 4), (1, 5)], 100),
                snake("b", &[(2, 0), (3, 0), (4, 0), (5, 0), (6, 0)], 100),
            ],
            &[],
            &[],
        );
        assert_eq!(choose("standard", &b), "up");
    }

    #[test]
    fn avoids_hazards_when_low_on_health() {
        let b = board(
            11,
            vec![
                snake("me", &[(5, 5), (5, 4), (5, 3)], 20),
                snake("other", &[(9, 9), (9, 8), (9, 7)], 100),
            ],
            &[(5, 9)],
            &[(4, 5), (5, 6)],
        );
        assert_eq!(choose("royale", &b), "right");
    }

    #[test]
    fn will_not_walk_into_deadly_hazard() {
        let b = board(
            11,
            vec![snake("me", &[(5, 5), (5, 4), (5, 3)], 10)],
            &[],
            &[(4, 5), (5, 6), (6, 5)],
        );
        let me = &b.snakes[0];
        let analysis = Analysis::new(Rules::from_game(&game("royale")), &b, me);
        assert_eq!(analysis.evaluate(Some(Coord { x: 5, y: 6 })), DEATH);
    }
}
