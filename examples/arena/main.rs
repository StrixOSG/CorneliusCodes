//! A local arena: plays many games between Cornelius and other snakes, and
//! reports how each did, so changes can be measured before they go live.
//!
//! ```text
//! cargo run --release --example arena -- --mode duel --games 200
//! cargo run --release --example arena -- --mode standard --lineup search,greedy,greedy,greedy
//! cargo run --release --example arena -- --mode standard --lineup search,pool,pool,pool
//! cargo run --release --example arena -- --mode duel --lineup search,http://localhost:8000
//! ```
//!
//! Players:
//! * `search`: the look-ahead Cornelius the server runs, thinking for `--budget` ms.
//! * `greedy`: the one-move-ahead Cornelius (the version before look-ahead).
//! * `hybrid`: `greedy` while there are two or more opponents, `search` after.
//! * `random`, `hungry`, `bully`, `spacey`, `tailchaser`, `straight`, `edger`:
//!   opponents with their own styles; see `bots.rs`.
//! * `http://host:port`: any Battlesnake server, called like the real game
//!   engine does (a reply slower than 500 ms repeats the snake's last move).
//! * `pool`: a different player each game, drawn from `--pool` (by default
//!   every built-in style plus `greedy`).
//!
//! `search@50` (or `hybrid@50`) gives that player its own budget in ms.
//!
//! Rules follow the official engine: fixed spawn points on 11x11, starting food
//! next to each snake and in the centre, 15% food spawn chance with at least
//! one food on the board, and in royale a hazard border that grows from a
//! random side every 25 turns (14 damage per turn).

mod bots;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use cornelius_codes::logic;
use cornelius_codes::sim::{Cell, Ctx, Dir, Rules, Snake, State};
use cornelius_codes::{Battlesnake, Board, Coord, Game, GameState};
use serde_json::{json, Value};

use bots::Bot;

const SIZE: i32 = 11;
const MAX_TURNS: u32 = 1000;
const FOOD_SPAWN_CHANCE: u64 = 15;
const MIN_FOOD: usize = 1;
const SHRINK_EVERY: u32 = 25;
const HAZARD_DAMAGE: i32 = 14;
const TIMEOUT_MS: u32 = 500;
const DEFAULT_POOL: &str = "greedy,hungry,bully,spacey,tailchaser,straight,edger,random";

#[derive(Clone, Debug)]
struct Player {
    label: String,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Search(Duration),
    Greedy,
    Hybrid(Duration),
    Bot(Bot),
    Http(String),
    /// Replaced by a player drawn from the pool at the start of each game.
    Pool,
}

impl Player {
    fn parse(spec: &str, budget: Duration) -> Player {
        let kind = if spec.starts_with("http://") || spec.starts_with("https://") {
            Kind::Http(spec.trim_end_matches('/').to_string())
        } else {
            let (name, ms) = match spec.split_once('@') {
                Some((name, ms)) => (name, Some(ms.parse::<u64>().expect("budget in ms"))),
                None => (spec, None),
            };
            let budget = ms.map(Duration::from_millis).unwrap_or(budget);
            match name {
                "search" => Kind::Search(budget),
                "greedy" => Kind::Greedy,
                "hybrid" => Kind::Hybrid(budget),
                "pool" => Kind::Pool,
                other => Kind::Bot(Bot::parse(other).unwrap_or_else(|| {
                    panic!(
                        "unknown player {:?} (use search, greedy, hybrid, random, hungry, \
                         bully, spacey, tailchaser, straight, edger, pool or an http:// URL)",
                        other
                    )
                })),
            }
        };
        Player {
            label: spec.to_string(),
            kind,
        }
    }

    /// The player's move, or `None` if it failed to answer in time.
    fn choose(&self, call: &Call, ctx: &Ctx, rng: &mut Rng) -> Option<Dir> {
        let Call {
            game,
            turn,
            board,
            me,
        } = call;
        let named = |name: &str| Dir::from_name(name);
        match &self.kind {
            Kind::Search(budget) => named(logic::get_move_within(game, turn, board, me, *budget)),
            Kind::Greedy => named(logic::greedy_move(game, turn, board, me)),
            Kind::Hybrid(budget) => named(if board.snakes.len() > 2 {
                logic::greedy_move(game, turn, board, me)
            } else {
                logic::get_move_within(game, turn, board, me, *budget)
            }),
            Kind::Bot(bot) => {
                let st = State::from_board(ctx, board, &me.id)?;
                Some(bot.choose(ctx, &st, rng))
            }
            Kind::Http(url) => {
                let started = Instant::now();
                let reply = post(url, "move", call)?;
                if started.elapsed() > Duration::from_millis(TIMEOUT_MS as u64) {
                    return None;
                }
                let value: Value = serde_json::from_str(&reply).ok()?;
                named(value.get("move")?.as_str()?)
            }
            Kind::Pool => unreachable!("pool players are drawn before the game"),
        }
    }
}

/// What a player is asked each turn.
struct Call<'a> {
    game: &'a Game,
    turn: &'a u32,
    board: &'a Board,
    me: &'a Battlesnake,
}

/// Sends `call` to a snake server's `/path`, returning the reply body.
fn post(url: &str, path: &str, call: &Call) -> Option<String> {
    let body = serde_json::to_string(&GameState {
        game: call.game.clone(),
        turn: *call.turn,
        board: call.board.clone(),
        you: call.me.clone(),
    })
    .ok()?;
    ureq::post(&format!("{}/{}", url, path))
        .timeout(Duration::from_millis(TIMEOUT_MS as u64 * 2))
        .set("Content-Type", "application/json")
        .send_string(&body)
        .ok()?
        .into_string()
        .ok()
}

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

struct GameResult {
    /// The players, by seat (pool players resolved).
    seats: Vec<Player>,
    /// Seat -> placement (1 = winner; snakes eliminated on the same turn share).
    placement: Vec<usize>,
    turns: u32,
    /// Slowest move per seat.
    slowest: Vec<Duration>,
    /// Moves per seat that didn't arrive in time.
    timeouts: Vec<u32>,
    /// Seat -> how and when it was eliminated, if it was.
    deaths: Vec<Option<(Cause, u32)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Cause {
    Wall,
    Body,
    HeadToHead,
    Starved,
    Hazard,
}

/// Why `seat`, alive before the turn and eliminated by it, was eliminated.
fn cause_of_death(ctx: &Ctx, before: &State, after: &State, moves: &[Dir], seat: usize) -> Cause {
    let target = match ctx.step(before.snakes[seat].head(), moves[seat]) {
        Some(t) => t,
        None => return Cause::Wall,
    };
    let snake = &after.snakes[seat];
    if snake.health <= 0 {
        return if ctx.hazard(target) > 0 {
            Cause::Hazard
        } else {
            Cause::Starved
        };
    }
    let met_head = after
        .snakes
        .iter()
        .enumerate()
        .any(|(j, o)| j != seat && o.head() == target && o.len() >= snake.len());
    let hit_body = after
        .snakes
        .iter()
        .any(|o| o.body.iter().skip(1).any(|&c| c == target));
    if met_head && !hit_body {
        Cause::HeadToHead
    } else {
        Cause::Body
    }
}

fn cell(x: i32, y: i32) -> Cell {
    (y * SIZE + x) as Cell
}

fn to_board(ctx: &Ctx, st: &State, hazards: &[Coord]) -> Board {
    Board {
        width: SIZE,
        height: SIZE,
        food: st.food.iter().map(|&f| ctx.coord(f)).collect(),
        hazards: hazards.to_vec(),
        snakes: st
            .snakes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.alive)
            .map(|(seat, s)| to_battlesnake(ctx, seat, s))
            .collect(),
    }
}

fn to_battlesnake(ctx: &Ctx, seat: usize, s: &Snake) -> Battlesnake {
    let body: Vec<Coord> = s.body.iter().map(|&c| ctx.coord(c)).collect();
    Battlesnake {
        head: body[0],
        length: body.len() as i32,
        body,
        health: s.health,
        id: format!("seat{}", seat),
        name: format!("seat{}", seat),
        latency: "0".to_string(),
        // The official engine sends empty strings here, not null.
        shout: Some(String::new()),
        squad: Some(String::new()),
    }
}

fn place_snakes(rng: &mut Rng, n: usize) -> Vec<Snake> {
    let (lo, mid, hi) = (1, SIZE / 2, SIZE - 2);
    let mut corners = vec![(lo, lo), (lo, hi), (hi, lo), (hi, hi)];
    let mut cardinals = vec![(lo, mid), (mid, lo), (mid, hi), (hi, mid)];
    rng.shuffle(&mut corners);
    rng.shuffle(&mut cardinals);
    let mut points = if rng.below(2) == 0 {
        [corners, cardinals].concat()
    } else {
        [cardinals, corners].concat()
    };
    points.truncate(n);
    points
        .into_iter()
        .map(|(x, y)| Snake {
            body: std::iter::repeat(cell(x, y)).take(3).collect(),
            health: 100,
            alive: true,
        })
        .collect()
}

fn place_start_food(rng: &mut Rng, ctx: &Ctx, st: &mut State) {
    let center = Coord {
        x: SIZE / 2,
        y: SIZE / 2,
    };
    for k in 0..st.snakes.len() {
        let head = ctx.coord(st.snakes[k].head());
        let mut options = Vec::new();
        for (dx, dy) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
            let p = Coord {
                x: head.x + dx,
                y: head.y + dy,
            };
            let c = match ctx.cell(p) {
                Some(c) => c,
                None => continue,
            };
            let corner = (p.x == 0 || p.x == SIZE - 1) && (p.y == 0 || p.y == SIZE - 1);
            let away = (p.x < head.x && head.x < center.x)
                || (center.x < head.x && head.x < p.x)
                || (p.y < head.y && head.y < center.y)
                || (center.y < head.y && head.y < p.y);
            if p != center && !corner && away && !st.food.contains(&c) {
                options.push(c);
            }
        }
        if !options.is_empty() {
            let pick = options[rng.below(options.len())];
            st.food.push(pick);
        }
    }
    let c = cell(center.x, center.y);
    if !st.food.contains(&c) {
        st.food.push(c);
    }
}

fn spawn_food(rng: &mut Rng, st: &mut State) {
    let wanted = if st.food.len() < MIN_FOOD {
        MIN_FOOD - st.food.len()
    } else if rng.below(100) < FOOD_SPAWN_CHANCE as usize {
        1
    } else {
        0
    };
    for _ in 0..wanted {
        let free: Vec<Cell> = (0..(SIZE * SIZE) as Cell)
            .filter(|c| !st.food.contains(c))
            .filter(|c| !st.snakes.iter().any(|s| s.alive && s.body.contains(c)))
            .collect();
        if free.is_empty() {
            return;
        }
        st.food.push(free[rng.below(free.len())]);
    }
}

/// The royale safe zone: everything outside it is hazard.
struct Zone {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
}

impl Zone {
    fn shrink(&mut self, rng: &mut Rng) {
        match rng.below(4) {
            0 if self.min_x < self.max_x => self.min_x += 1,
            1 if self.min_x < self.max_x => self.max_x -= 1,
            2 if self.min_y < self.max_y => self.min_y += 1,
            3 if self.min_y < self.max_y => self.max_y -= 1,
            _ => {}
        }
    }

    fn hazards(&self) -> Vec<Coord> {
        let mut out = Vec::new();
        for y in 0..SIZE {
            for x in 0..SIZE {
                if x < self.min_x || x > self.max_x || y < self.min_y || y > self.max_y {
                    out.push(Coord { x, y });
                }
            }
        }
        out
    }
}

/// Prints the board before the turn `seat` was eliminated, and what its
/// search thought of each move (searched again from that position).
#[allow(clippy::too_many_arguments)]
fn print_death(
    game: usize,
    turn: u32,
    seat: usize,
    cause: Cause,
    ctx: &Ctx,
    before: &State,
    moves: &[Dir],
    seats: &[Player],
) {
    let mut out = format!(
        "\n=== game {} turn {}: seat {} ({}) eliminated by {:?}, moved {}\n",
        game,
        turn,
        seat,
        seats[seat].label,
        cause,
        moves[seat].name()
    );
    for y in (0..SIZE).rev() {
        for x in 0..SIZE {
            let c = cell(x, y);
            let mut ch = if before.food.contains(&c) {
                '*'
            } else if ctx.hazard(c) > 0 {
                '~'
            } else {
                '.'
            };
            for (k, s) in before.snakes.iter().enumerate() {
                if !s.alive {
                    continue;
                }
                if s.head() == c {
                    ch = (b'A' + k as u8) as char;
                } else if s.body.contains(&c) {
                    ch = (b'a' + k as u8) as char;
                }
            }
            out.push(ch);
            out.push(' ');
        }
        out.push('\n');
    }
    for (k, s) in before.snakes.iter().enumerate() {
        if s.alive {
            out.push_str(&format!(
                "  {} ({}): length {} health {} moved {}\n",
                (b'A' + k as u8) as char,
                seats[k].label,
                s.len(),
                s.health,
                moves[k].name()
            ));
        }
    }
    // Search again from the eliminated snake's point of view.
    let mut view = before.clone();
    view.snakes.swap(0, seat);
    if let Kind::Search(budget) = seats[seat].kind {
        match cornelius_codes::search::search(ctx, &view, budget) {
            Some(o) => out.push_str(&format!(
                "  search: depth {} nodes {} {:?}\n",
                o.depth, o.nodes, o.scores
            )),
            None => out.push_str("  search: every move is fatal\n"),
        }
    }
    println!("{}", out);
}

fn play(index: usize, seed: u64, mode: &str, seats: Vec<Player>, trace: bool) -> GameResult {
    let mut rng = Rng::new(seed ^ (index as u64).wrapping_mul(0xA24B_AED4_963E_E407));
    let royale = mode == "royale";
    let ruleset_name = if royale { "royale" } else { "standard" };
    let rules = Rules {
        wrapped: false,
        constrictor: false,
        hazard_damage: HAZARD_DAMAGE,
        royale,
    };
    let game = Game {
        id: format!("arena-{}-{}", seed, index),
        // The full settings the official engine sends; some snakes require them.
        ruleset: HashMap::from([
            ("name".to_string(), json!(ruleset_name)),
            ("version".to_string(), json!("v1.2.3")),
            (
                "settings".to_string(),
                json!({
                    "foodSpawnChance": FOOD_SPAWN_CHANCE,
                    "minimumFood": MIN_FOOD,
                    "hazardDamagePerTurn": HAZARD_DAMAGE,
                    "hazardMap": "",
                    "hazardMapAuthor": "",
                    "royale": { "shrinkEveryNTurns": SHRINK_EVERY },
                    "squad": {
                        "allowBodyCollisions": false,
                        "sharedElimination": false,
                        "sharedHealth": false,
                        "sharedLength": false
                    }
                }),
            ),
        ]),
        timeout: TIMEOUT_MS,
    };

    let mut zone = Zone {
        min_x: 0,
        max_x: SIZE - 1,
        min_y: 0,
        max_y: SIZE - 1,
    };
    let mut hazards: Vec<Coord> = Vec::new();
    let mut ctx = Ctx::new(SIZE, SIZE, rules, &hazards);
    let mut st = State {
        snakes: place_snakes(&mut rng, seats.len()),
        food: Vec::new(),
    };
    place_start_food(&mut rng, &ctx, &mut st);

    let n = seats.len();
    let mut eliminated_on: Vec<Option<u32>> = vec![None; n];
    let mut deaths: Vec<Option<(Cause, u32)>> = vec![None; n];
    let mut slowest = vec![Duration::ZERO; n];
    let mut timeouts = vec![0u32; n];
    // A snake that doesn't answer in time repeats its last move.
    let mut last_moves = vec![Dir::Up; n];
    let mut turn = 0u32;

    let tell_servers = |path: &str, ctx: &Ctx, st: &State, hazards: &[Coord], turn: u32| {
        let board = to_board(ctx, st, hazards);
        for (seat, player) in seats.iter().enumerate() {
            if let Kind::Http(url) = &player.kind {
                let me = to_battlesnake(ctx, seat, &st.snakes[seat]);
                let call = Call {
                    game: &game,
                    turn: &turn,
                    board: &board,
                    me: &me,
                };
                let _ = post(url, path, &call);
            }
        }
    };
    tell_servers("start", &ctx, &st, &hazards, 0);

    while st.snakes.iter().filter(|s| s.alive).count() > if n > 1 { 1 } else { 0 }
        && turn < MAX_TURNS
    {
        let board = to_board(&ctx, &st, &hazards);
        let mut moves = last_moves.clone();
        for seat in 0..n {
            if !st.snakes[seat].alive {
                continue;
            }
            let me = to_battlesnake(&ctx, seat, &st.snakes[seat]);
            let call = Call {
                game: &game,
                turn: &turn,
                board: &board,
                me: &me,
            };
            let started = Instant::now();
            match seats[seat].choose(&call, &ctx, &mut rng) {
                Some(d) => moves[seat] = d,
                None => timeouts[seat] += 1,
            }
            slowest[seat] = slowest[seat].max(started.elapsed());
        }
        last_moves = moves.clone();

        let before = st.clone();
        st.step(&ctx, &moves);
        turn += 1;
        for seat in 0..n {
            if !st.snakes[seat].alive && eliminated_on[seat].is_none() {
                eliminated_on[seat] = Some(turn);
                let cause = cause_of_death(&ctx, &before, &st, &moves, seat);
                deaths[seat] = Some((cause, turn));
                if trace && matches!(seats[seat].kind, Kind::Search(_)) {
                    print_death(index, turn, seat, cause, &ctx, &before, &moves, &seats);
                }
            }
        }

        spawn_food(&mut rng, &mut st);
        if royale && turn % SHRINK_EVERY == 0 {
            zone.shrink(&mut rng);
            hazards = zone.hazards();
            ctx = Ctx::new(SIZE, SIZE, rules, &hazards);
        }
    }
    tell_servers("end", &ctx, &st, &hazards, turn);

    // Survivors share first place; everyone else ranks by how long they lasted.
    let lasted: Vec<u32> = eliminated_on.iter().map(|e| e.unwrap_or(u32::MAX)).collect();
    let placement = (0..n)
        .map(|seat| 1 + lasted.iter().filter(|&&t| t > lasted[seat]).count())
        .collect();

    GameResult {
        seats,
        placement,
        turns: turn,
        slowest,
        timeouts,
        deaths,
    }
}

/// Results for one player label, across all its seats and games.
#[derive(Default)]
struct Tally {
    games: usize,
    wins: usize,
    shared: usize,
    placement_sum: usize,
    /// Sum over games of 1 / number of snakes: the wins expected by chance.
    fair_wins: f64,
    slowest: Duration,
    timeouts: u32,
    causes: BTreeMap<Cause, (usize, u64)>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    };

    let mode = arg("--mode").unwrap_or_else(|| "duel".to_string());
    let games: usize = arg("--games").map_or(100, |v| v.parse().expect("--games"));
    let budget = Duration::from_millis(arg("--budget").map_or(60, |v| v.parse().expect("--budget")));
    let threads: usize = arg("--threads").map_or_else(
        || thread::available_parallelism().map_or(4, |n| n.get() / 2),
        |v| v.parse().expect("--threads"),
    );
    let seed: u64 = arg("--seed").map_or(1, |v| v.parse().expect("--seed"));
    // Print the board each time a `search` player is eliminated.
    let trace = args.iter().any(|a| a == "--trace");
    let default_lineup = match mode.as_str() {
        "duel" => "search,greedy",
        "standard" | "royale" => "search,greedy,greedy,greedy",
        other => panic!("unknown mode {:?} (use duel, standard or royale)", other),
    };
    let parse_list = |list: &str| -> Vec<Player> {
        list.split(',')
            .map(|spec| Player::parse(spec.trim(), budget))
            .collect()
    };
    let lineup = parse_list(&arg("--lineup").unwrap_or_else(|| default_lineup.to_string()));
    let pool = parse_list(&arg("--pool").unwrap_or_else(|| DEFAULT_POOL.to_string()));
    assert!(
        pool.iter().all(|p| !matches!(p.kind, Kind::Pool)),
        "the pool can't contain pool"
    );

    println!(
        "{} games of {} ({}), {} threads, default budget {}ms",
        games,
        mode,
        lineup.iter().map(|p| p.label.as_str()).collect::<Vec<_>>().join(" vs "),
        threads,
        budget.as_millis()
    );
    if lineup.iter().any(|p| matches!(p.kind, Kind::Pool)) {
        println!(
            "pool: {}",
            pool.iter().map(|p| p.label.as_str()).collect::<Vec<_>>().join(", ")
        );
    }

    let lineup = Arc::new(lineup);
    let pool = Arc::new(pool);
    let mode = Arc::new(mode);
    let next = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();

    for _ in 0..threads.max(1) {
        let (lineup, pool, mode, next, tx) =
            (lineup.clone(), pool.clone(), mode.clone(), next.clone(), tx.clone());
        thread::spawn(move || loop {
            let index = next.fetch_add(1, Ordering::SeqCst);
            if index >= games {
                break;
            }
            // Rotate seats so nobody always gets the same spawn order, and
            // draw pool players.
            let n = lineup.len();
            let mut draw = Rng::new(seed.wrapping_add(index as u64 * 7919));
            let seats: Vec<Player> = (0..n)
                .map(|s| match &lineup[(s + index) % n].kind {
                    Kind::Pool => pool[draw.below(pool.len())].clone(),
                    _ => lineup[(s + index) % n].clone(),
                })
                .collect();
            let result = play(index, seed, &mode, seats, trace);
            if tx.send(result).is_err() {
                break;
            }
        });
    }
    drop(tx);

    // Labels in the order first seen: the lineup first, then pool players.
    let mut order: Vec<String> = Vec::new();
    let mut tallies: HashMap<String, Tally> = HashMap::new();
    let mut turns = 0u64;
    let mut done = 0usize;

    for result in rx {
        done += 1;
        turns += result.turns as u64;
        let n = result.seats.len();
        let firsts = result.placement.iter().filter(|&&p| p == 1).count();
        for (seat, player) in result.seats.iter().enumerate() {
            if !tallies.contains_key(&player.label) {
                order.push(player.label.clone());
            }
            let t = tallies.entry(player.label.clone()).or_default();
            t.games += 1;
            t.fair_wins += 1.0 / n as f64;
            let place = result.placement[seat];
            t.placement_sum += place;
            if place == 1 {
                if firsts == 1 {
                    t.wins += 1;
                } else {
                    t.shared += 1;
                }
            }
            t.slowest = t.slowest.max(result.slowest[seat]);
            t.timeouts += result.timeouts[seat];
            if let Some((cause, turn)) = result.deaths[seat] {
                let entry = t.causes.entry(cause).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += turn as u64;
            }
        }
        if done % 25 == 0 || done == games {
            eprintln!("  {}/{} games...", done, games);
        }
    }
    order.sort_by_key(|label| {
        lineup
            .iter()
            .position(|p| &p.label == label)
            .unwrap_or(usize::MAX)
    });

    println!(
        "\nfinished in {:.1}s, average game {:.0} turns\n",
        started.elapsed().as_secs_f64(),
        turns as f64 / done.max(1) as f64
    );
    println!(
        "{:<24} {:>6} {:>6} {:>7} {:>11} {:>7} {:>10} {:>9} {:>9}",
        "player", "seats", "wins", "win %", "fair share", "shared", "avg place", "slowest", "timeouts"
    );
    for label in &order {
        let t = &tallies[label];
        println!(
            "{:<24} {:>6} {:>6} {:>6.1}% {:>10.1}% {:>7} {:>10.2} {:>7}ms {:>9}",
            label,
            t.games,
            t.wins,
            100.0 * t.wins as f64 / t.games.max(1) as f64,
            100.0 * t.fair_wins / t.games.max(1) as f64,
            t.shared,
            t.placement_sum as f64 / t.games.max(1) as f64,
            t.slowest.as_millis(),
            t.timeouts
        );
    }

    println!("\nhow each player was eliminated (count, average turn):");
    for label in &order {
        let list: Vec<String> = tallies[label]
            .causes
            .iter()
            .map(|(cause, (count, sum))| {
                format!("{:?} {} (t{:.0})", cause, count, *sum as f64 / *count as f64)
            })
            .collect();
        println!("{:<24} {}", label, list.join(", "));
    }
}
