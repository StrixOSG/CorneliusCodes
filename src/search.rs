//! Looking ahead.
//!
//! Cornelius imagines the next few turns with [`crate::sim`]. Each turn of the
//! imagined game, they pick their move and then assume the nearest opponents
//! answer with whatever is worst for Cornelius (a "paranoid" search: a
//! careless opponent can only do better for Cornelius than that). Opponents
//! further away move by a simple, sensible rule instead, which keeps the search
//! fast in four-snake games.
//!
//! The search goes one turn deeper at a time until the time budget is spent,
//! and positions at the end of each imagined line are scored by [`evaluate`].
//!
//! Safety comes first in every score. A move that loses against the opponents'
//! best replies within the lookahead scores below every move that doesn't,
//! however much food or territory it wins. Length and appetite only tip the
//! balance between safe moves.

use std::time::{Duration, Instant};

use crate::sim::{Bits, Cell, CellSet, Ctx, Dir, State};

/// Cornelius is eliminated. Later is better, so each turn survived adds `PLY`.
pub const DEATH: f64 = -1_000_000_000.0;
/// Every opponent is eliminated and Cornelius is not. Sooner is better.
pub const WIN: f64 = 1_000_000_000.0;
/// Cornelius and the last opponents are eliminated on the same turn.
const DRAW: f64 = DEATH / 2.0;
const PLY: f64 = 1_000.0;
const MAX_DEPTH: u32 = 60;
/// How many opponents are always searched as adversaries. The rest move by
/// rule, unless their head is within `CLOSE` squares of Cornelius's.
const MAX_ACTIVE: usize = 2;
const CLOSE: i32 = 3;
const MAX_ACTIVE_WHEN_CLOSE: usize = 3;
/// With two or more opponents, they are only assumed to play against
/// Cornelius for this many turns; after that they move by rule. Several
/// opponents all playing perfectly against Cornelius is too pessimistic: it
/// makes every contested food look deadly, so Cornelius never eats.
const ADVERSARIAL_TURNS_MULTI: u32 = 2;
/// Opponents at least as long as Cornelius can win a head-to-head, and strong
/// ones hunt shorter snakes into corners over several turns. They are assumed
/// to play against Cornelius for this many turns instead. Arena results:
/// against three strong open-source snakes (snork) in standard, wins went from
/// 3/20 to 8/20; against the earlier version in the same games, 46/80 to 31/80.
/// But in royale the shallower search it causes lost badly (11/40 against
/// 27/40), and still leaned worse when switched off once hazards appeared, so
/// it never applies in royale or on boards with hazards. Six turns was worse:
/// 1/12 wins against snork where four turns won 4/12 on the same seeds.
const THREAT_TURNS_MULTI: u32 = 4;

// Position scores. Territory is roughly one point per square.
/// Cornelius has less room than their length: probably trapped.
const TRAPPED: f64 = -50_000.0;
/// Cornelius can't reach food before running out of health.
const STARVING: f64 = -40_000.0;
/// An opponent has less room than their length.
const OPPONENT_TRAPPED: f64 = 1_500.0;
/// An opponent has been eliminated.
const KILL: f64 = 300.0;

/// Whether to count squares a snake can wait for as a body moves away, in its
/// room (`fill`) and in the territory race: only in royale. Arena results
/// against the previous version in the same games (a same-version
/// calibration gave 15-18 and 40-36, so these differences are real):
/// royale 23-14 with it; standard 29-47 (room only 29-47, territory only
/// 31-45); duels even, 31-28.
fn wait_for_bodies(ctx: &Ctx) -> bool {
    ctx.rules.royale
}

/// Best-reply search (Schadd & Winands, 2011) with several searched
/// opponents: each turn, only the one opponent whose reply hurts Cornelius
/// most answers against them, while the others make their predicted moves.
/// Paranoid search instead lets every searched opponent gang up at once,
/// which is costly (up to 27 replies a turn instead of 9) and too timid.
/// Off: in standard it won 30 games to 41 for the paranoid version.
const BEST_REPLY: bool = false;
/// Marks a remembered best reply as (snake, move) rather than one move per
/// searched opponent.
const BEST_REPLY_TAG: u8 = 0x80;

pub struct Outcome {
    pub best: Dir,
    pub score: f64,
    /// Turns looked ahead in the last complete search.
    pub depth: u32,
    pub nodes: u64,
    /// Every move considered, best first.
    pub scores: Vec<(Dir, f64)>,
}

/// Chooses Cornelius's (snake 0's) move, looking ahead for at most `budget`.
/// Returns `None` if every move is certainly fatal.
pub fn search(ctx: &Ctx, root: &State, budget: Duration) -> Option<Outcome> {
    search_limited(ctx, root, budget, MAX_DEPTH)
}

/// Like [`search`], but never looking more than `max_depth` turns ahead.
pub fn search_limited(ctx: &Ctx, root: &State, budget: Duration, max_depth: u32) -> Option<Outcome> {
    let started = Instant::now();
    let mut moves: Vec<Dir> = Dir::ALL
        .iter()
        .copied()
        .filter(|&d| !root.is_fatal(ctx, 0, d))
        .collect();
    match moves.len() {
        0 => return None,
        1 => {
            return Some(Outcome {
                best: moves[0],
                score: 0.0,
                depth: 0,
                nodes: 0,
                scores: vec![(moves[0], 0.0)],
            })
        }
        _ => {}
    }

    let mut searcher = Searcher::new(ctx, root, started + budget);
    let mut best: Option<Outcome> = None;
    // The deepest ranking in which some move didn't lose.
    let mut last_hopeful: Option<Vec<(Dir, f64)>> = None;

    for depth in 1..=max_depth.min(MAX_DEPTH) {
        let iteration_started = Instant::now();
        let mut ranked = match searcher.root(root, &moves, depth) {
            Some(scores) => scores,
            None => break,
        };
        // Best first; a stable sort keeps the earlier move on ties.
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        if searcher.aborted {
            // Time ran out partway through this depth. The moves that finished
            // were searched in order, starting with the previous best, so one
            // that scored higher really is better at this depth.
            let (d, s) = ranked[0];
            match best.as_mut() {
                Some(prev) if s > DRAW / 2.0 && d != prev.best => {
                    prev.best = d;
                    prev.score = s;
                }
                Some(_) => {}
                None => {
                    best = Some(Outcome {
                        best: d,
                        score: s,
                        depth,
                        nodes: searcher.nodes,
                        scores: ranked,
                    })
                }
            }
            break;
        }
        moves = ranked.iter().map(|&(d, _)| d).collect();
        let (mut top, top_score) = ranked[0];

        if top_score <= DRAW / 2.0 {
            // Every move loses if the opponents all play perfectly against
            // Cornelius. Real opponents rarely do, so rather than the move that
            // loses latest, play the move that looked best before this depth,
            // as long as it doesn't lose within two turns.
            if let Some(hopeful) = &last_hopeful {
                let lasts = |d: Dir| {
                    ranked
                        .iter()
                        .find(|&&(m, _)| m == d)
                        .map_or(false, |&(_, s)| !loses_within(s, 2))
                };
                if let Some(&(d, _)) = hopeful.iter().find(|&&(d, _)| lasts(d)) {
                    top = d;
                }
            }
        } else {
            last_hopeful = Some(ranked.clone());
        }

        best = Some(Outcome {
            best: top,
            score: top_score,
            depth,
            nodes: searcher.nodes,
            scores: ranked,
        });

        // A forced result doesn't change by looking deeper.
        if top_score >= WIN / 2.0 || top_score <= DRAW / 2.0 {
            break;
        }
        // The next depth takes longer than this one did. If less time is left
        // than this one took, it would hardly get through its first move.
        if started.elapsed() + iteration_started.elapsed() > budget {
            break;
        }
    }

    // Even depth 1 ran out of time: fall back to a single quick look.
    best.or_else(|| {
        let mut quick = Searcher::new(ctx, root, Instant::now() + Duration::from_secs(1));
        let mut ranked = quick.root(root, &moves, 1)?;
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Some(Outcome {
            best: ranked[0].0,
            score: ranked[0].1,
            depth: 1,
            nodes: quick.nodes,
            scores: ranked,
        })
    })
}

/// A searched opponent's replies to try, in order (at most four).
#[derive(Clone, Copy)]
struct Replies {
    dirs: [Dir; 4],
    len: u8,
}

impl Replies {
    const EMPTY: Replies = Replies {
        dirs: [Dir::Up; 4],
        len: 0,
    };

    fn push(&mut self, d: Dir) {
        self.dirs[self.len as usize] = d;
        self.len += 1;
    }

    fn as_slice(&self) -> &[Dir] {
        &self.dirs[..self.len as usize]
    }

    fn as_mut(&mut self) -> &mut [Dir] {
        &mut self.dirs[..self.len as usize]
    }
}

/// Size of the move-ordering memory (a power of two).
const TABLE_SIZE: usize = 1 << 16;
/// No move remembered.
const NONE: u8 = u8::MAX;

/// What the search remembers about a position, to try the best moves first
/// next time it meets it (in the next, deeper iteration). Only the order of
/// moves comes from here, never a score, so it can't change any result; it
/// just lets alpha-beta skip more.
#[derive(Clone, Copy)]
struct Remembered {
    key: u64,
    /// Cornelius's best move here, as an index into `Dir::ALL`.
    best: u8,
    /// For each of Cornelius's moves, the opponents' reply that was worst for
    /// Cornelius: two bits per searched opponent, in `options` order.
    refutation: [u8; 4],
}

const FORGOTTEN: Remembered = Remembered {
    key: 0,
    best: NONE,
    refutation: [NONE; 4],
};

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// A fingerprint of a position: bodies in order, health and food.
fn fingerprint(st: &State) -> u64 {
    let mut h = 0x243f_6a88_85a3_08d3u64;
    for (k, snake) in st.snakes.iter().enumerate() {
        h = mix(h ^ ((k as u64) << 40) ^ snake.alive as u64);
        if snake.alive {
            for &c in &snake.body {
                h = mix(h ^ c as u64);
            }
            h = mix(h ^ ((snake.health as u64) << 20));
        }
    }
    let mut food = 0u64;
    for &f in &st.food {
        food ^= mix(f as u64 ^ 0x5555_0000);
    }
    mix(h ^ food)
}

/// Whether `score` is a loss (or draw) at most `turns` turns from now.
fn loses_within(score: f64, turns: u32) -> bool {
    let limit = turns as f64 * PLY + PLY / 2.0;
    (score >= DEATH && score <= DEATH + limit) || (score >= DRAW && score <= DRAW + limit)
}

struct Searcher<'a> {
    ctx: &'a Ctx,
    /// Opponents searched as adversaries; the rest move by `passive_move`.
    active: Vec<usize>,
    /// Turns from now after which every opponent moves by `passive_move`.
    adversarial_turns: u32,
    /// Turns from now for which opponents at least as long as Cornelius
    /// still play against them (see `THREAT_TURNS_MULTI`).
    threat_turns: u32,
    opponents_at_root: usize,
    deadline: Instant,
    nodes: u64,
    aborted: bool,
    scratch: Scratch,
    memory: Vec<Remembered>,
    /// Spare positions to copy children into, reused to save allocating.
    pool: Vec<State>,
    /// Bit boards for predicting unsearched opponents by territory
    /// (`territory_move`); `None` uses `passive_move`.
    predict_bits: Option<Bits>,
}

impl<'a> Searcher<'a> {
    fn new(ctx: &'a Ctx, root: &State, deadline: Instant) -> Searcher<'a> {
        let my_head = root.snakes[0].head();
        let mut opponents: Vec<usize> = (1..root.snakes.len())
            .filter(|&k| root.snakes[k].alive)
            .collect();
        let distance = |k: usize| ctx.distance(my_head, root.snakes[k].head());
        opponents.sort_by_key(|&k| distance(k));
        let active = opponents
            .iter()
            .enumerate()
            .take_while(|&(i, &k)| i < MAX_ACTIVE || (i < MAX_ACTIVE_WHEN_CLOSE && distance(k) <= CLOSE))
            .count();
        opponents.truncate(active);
        let opponents_at_root = root.alive_opponents();
        Searcher {
            ctx,
            adversarial_turns: if opponents_at_root >= 2 {
                ADVERSARIAL_TURNS_MULTI
            } else {
                u32::MAX
            },
            threat_turns: if ctx.any_hazards || ctx.rules.royale {
                0
            } else {
                THREAT_TURNS_MULTI
            },
            opponents_at_root,
            active: opponents,
            predict_bits: if PREDICT_BY_TERRITORY && !ctx.any_hazards && !ctx.rules.royale {
                fast_bits(ctx)
            } else {
                None
            },
            deadline,
            nodes: 0,
            aborted: false,
            scratch: Scratch::new(ctx.cells()),
            memory: vec![FORGOTTEN; TABLE_SIZE],
            pool: Vec::new(),
        }
    }

    fn recall(&self, key: u64) -> Remembered {
        let entry = self.memory[key as usize & (TABLE_SIZE - 1)];
        if entry.key == key {
            entry
        } else {
            FORGOTTEN
        }
    }

    fn remember(&mut self, key: u64, update: impl FnOnce(&mut Remembered)) {
        let entry = &mut self.memory[key as usize & (TABLE_SIZE - 1)];
        if entry.key != key {
            *entry = Remembered { key, ..FORGOTTEN };
        }
        update(entry);
    }

    /// Scores each of `moves` searched `depth` turns deep, in the order given.
    /// If time runs out partway, returns the moves finished so far (`None` if
    /// none were).
    fn root(&mut self, st: &State, moves: &[Dir], depth: u32) -> Option<Vec<(Dir, f64)>> {
        let mut alpha = f64::NEG_INFINITY;
        let mut scores = Vec::with_capacity(moves.len());
        let blocked = st.blocked();
        let key = fingerprint(st);
        for &m in moves {
            let v = self.min_node(st, key, &blocked, m, depth, 0, alpha, f64::INFINITY);
            if self.aborted {
                return if scores.is_empty() { None } else { Some(scores) };
            }
            scores.push((m, v));
            if v > alpha {
                alpha = v;
            }
        }
        Some(scores)
    }

    /// Cornelius to choose a move.
    fn max_node(&mut self, st: &State, depth: u32, ply: u32, mut alpha: f64, beta: f64) -> f64 {
        self.nodes += 1;
        if self.nodes & 255 == 0 && Instant::now() >= self.deadline {
            self.aborted = true;
        }
        if self.aborted {
            return 0.0;
        }
        if let Some(v) = self.terminal(st, ply) {
            return v;
        }
        if depth == 0 {
            return evaluate(self.ctx, st, self.opponents_at_root, &mut self.scratch);
        }

        // Last iteration's best move here first.
        let key = fingerprint(st);
        let remembered = self.recall(key).best;
        let mut order = Dir::ALL;
        if remembered != NONE {
            order[..=remembered as usize].rotate_right(1);
        }

        let blocked = st.blocked();
        let mut best = f64::NEG_INFINITY;
        let mut best_move = NONE;
        for d in order {
            if st.is_fatal_given(self.ctx, &blocked, 0, d) {
                continue;
            }
            let v = self.min_node(st, key, &blocked, d, depth, ply, alpha, beta);
            if self.aborted {
                return 0.0;
            }
            if v > best {
                best = v;
                best_move = d as u8;
                if best > alpha {
                    alpha = best;
                }
                if alpha >= beta {
                    break;
                }
            }
        }
        if best == f64::NEG_INFINITY {
            // Every move is fatal: eliminated next turn.
            return DEATH + (ply + 1) as f64 * PLY;
        }
        self.remember(key, |r| r.best = best_move);
        best
    }

    /// Cornelius has chosen `mine` in the position with fingerprint `key`;
    /// the opponents answer.
    #[allow(clippy::too_many_arguments)]
    fn min_node(
        &mut self,
        st: &State,
        key: u64,
        blocked: &CellSet,
        mine: Dir,
        depth: u32,
        ply: u32,
        alpha: f64,
        mut beta: f64,
    ) -> f64 {
        let ctx = self.ctx;
        let n = st.snakes.len();
        // On the stack for the usual few snakes.
        let mut moves_inline = [Dir::Up; 8];
        let mut moves_heap = Vec::new();
        let moves: &mut [Dir] = if n <= moves_inline.len() {
            &mut moves_inline[..n]
        } else {
            moves_heap.resize(n, Dir::Up);
            &mut moves_heap
        };
        moves[0] = mine;
        // Which opponents play against Cornelius at this depth: searched ones,
        // for the first turns, and for longer if they could win a head-to-head.
        let my_len = st.snakes[0].len();
        let adversarial = |k: usize| {
            k > 0
                && st.snakes[k].alive
                && self.active.contains(&k)
                && (ply < self.adversarial_turns || (ply < self.threat_turns && st.snakes[k].len() >= my_len))
        };
        for k in 1..n {
            if st.snakes[k].alive && !adversarial(k) {
                moves[k] = match self.predict_bits {
                    Some(bits) => territory_move(ctx, &bits, st, blocked, k),
                    None => passive_move(ctx, st, blocked, k),
                };
            }
        }

        // Each searched opponent's sensible moves: last iteration's best reply
        // first, then those closest to Cornelius (the most dangerous, so trying
        // them early prunes more).
        let refutation = self.recall(key).refutation[mine as usize];
        let my_target = ctx.step(st.snakes[0].head(), mine);
        let mut options = [(0usize, Replies::EMPTY); MAX_ACTIVE_WHEN_CLOSE];
        let mut searched = 0;
        for &k in &self.active {
            if !adversarial(k) {
                continue;
            }
            let mut list = Replies::EMPTY;
            for d in Dir::ALL {
                if !st.is_fatal_given(ctx, blocked, k, d) {
                    list.push(d);
                }
            }
            if list.len == 0 {
                list.push(Dir::Up);
            } else if let Some(target) = my_target {
                // A stable sort, so equally close moves keep `Dir::ALL` order.
                list.as_mut().sort_by_key(|&d| {
                    ctx.step(st.snakes[k].head(), d)
                        .map_or(i32::MAX, |c| ctx.distance(c, target))
                });
            }
            let o = searched;
            if refutation != NONE && refutation & BEST_REPLY_TAG == 0 && o < 4 {
                let wanted = (refutation >> (2 * o)) & 3;
                let dirs = list.as_mut();
                if let Some(at) = dirs.iter().position(|&d| d as u8 == wanted) {
                    dirs[..=at].rotate_right(1);
                }
            }
            options[searched] = (k, list);
            searched += 1;
        }
        let options = &mut options[..searched];

        if BEST_REPLY && options.len() > 1 {
            return self.best_reply(st, key, blocked, mine, moves, options, refutation, depth, ply, alpha, beta);
        }

        let mut choice = [0usize; MAX_ACTIVE_WHEN_CLOSE];
        let choice = &mut choice[..searched];
        let mut worst = f64::INFINITY;
        let mut worst_reply = NONE;
        'replies: loop {
            for (o, (k, list)) in options.iter().enumerate() {
                moves[*k] = list.dirs[choice[o]];
            }
            let v = self.child(st, moves, depth, ply, alpha, beta);
            if self.aborted {
                return 0.0;
            }
            if v < worst {
                worst = v;
                worst_reply = options
                    .iter()
                    .enumerate()
                    .take(4)
                    .fold(0u8, |code, (o, (_, list))| code | ((list.dirs[choice[o]] as u8) << (2 * o)));
                if worst < beta {
                    beta = worst;
                }
                if worst <= alpha {
                    break;
                }
            }
            // Next combination of opponent moves.
            let mut o = 0;
            loop {
                if o == choice.len() {
                    break 'replies;
                }
                choice[o] += 1;
                if choice[o] < options[o].1.len as usize {
                    break;
                }
                choice[o] = 0;
                o += 1;
            }
        }
        if !options.is_empty() {
            self.remember(key, |r| r.refutation[mine as usize] = worst_reply);
        }
        worst
    }

    /// The opponents' answer to `mine` by best-reply search: every searched
    /// opponent tries each of its `options` in turn while all the others make
    /// their predicted moves; the reply worst for Cornelius counts.
    #[allow(clippy::too_many_arguments)]
    fn best_reply(
        &mut self,
        st: &State,
        key: u64,
        blocked: &CellSet,
        mine: Dir,
        moves: &mut [Dir],
        options: &mut [(usize, Replies)],
        refutation: u8,
        depth: u32,
        ply: u32,
        alpha: f64,
        mut beta: f64,
    ) -> f64 {
        let ctx = self.ctx;
        for &(k, _) in options.iter() {
            moves[k] = passive_move(ctx, st, blocked, k);
        }
        // Last iteration's most damaging reply first.
        if refutation != NONE && refutation & BEST_REPLY_TAG != 0 {
            let snake = ((refutation >> 2) & 0x1f) as usize;
            let dir = refutation & 3;
            if let Some(o) = options.iter().position(|&(k, _)| k == snake) {
                options[..=o].rotate_right(1);
                let list = &mut options[0].1;
                if let Some(at) = list.as_mut().iter().position(|&d| d as u8 == dir) {
                    list.as_mut()[..=at].rotate_right(1);
                }
            }
        }

        let mut worst = f64::INFINITY;
        let mut worst_reply = NONE;
        'replies: for (k, list) in options.iter() {
            let predicted = moves[*k];
            for &d in list.as_slice() {
                moves[*k] = d;
                let v = self.child(st, moves, depth, ply, alpha, beta);
                if self.aborted {
                    return 0.0;
                }
                if v < worst {
                    worst = v;
                    worst_reply = BEST_REPLY_TAG | ((*k as u8 & 0x1f) << 2) | d as u8;
                    if worst < beta {
                        beta = worst;
                    }
                    if worst <= alpha {
                        break 'replies;
                    }
                }
            }
            moves[*k] = predicted;
        }
        self.remember(key, |r| r.refutation[mine as usize] = worst_reply);
        worst
    }

    /// The value for Cornelius of playing `moves` from `st`, searched `depth - 1`
    /// more turns. The new position is built in a reused buffer.
    #[allow(clippy::too_many_arguments)]
    fn child(&mut self, st: &State, moves: &[Dir], depth: u32, ply: u32, alpha: f64, beta: f64) -> f64 {
        let mut child = match self.pool.pop() {
            Some(mut spare) => {
                spare.clone_from(st);
                spare
            }
            None => st.clone(),
        };
        child.step(self.ctx, moves);
        let v = self.max_node(&child, depth - 1, ply + 1, alpha, beta);
        self.pool.push(child);
        v
    }

    fn terminal(&self, st: &State, ply: u32) -> Option<f64> {
        let opponents = st.alive_opponents();
        if !st.snakes[0].alive {
            let base = if opponents == 0 { DRAW } else { DEATH };
            return Some(base + ply as f64 * PLY);
        }
        if self.opponents_at_root > 0 && opponents == 0 {
            return Some(WIN - ply as f64 * PLY);
        }
        None
    }
}

/// Predict unsearched opponents by the territory each move wins them
/// (`territory_move`) instead of by `passive_move`.
const PREDICT_BY_TERRITORY: bool = true;
/// In `territory_move`: a square next to the head of a snake at least as long.
const PREDICT_HEAD_RISK: i32 = 1_000;
/// In `territory_move`: a hungry snake's move closer to food, in squares.
const PREDICT_FOOD: i32 = 5;

/// How an opponent that isn't being searched moves, like a snake that plays
/// for space: the safe move that wins it the most territory (squares it
/// reaches before every other head), avoiding squares next to heads that could
/// beat it, and leaning towards food when hungry. `passive_move` ("head for
/// food, keep some room") let opponents wander off while the real ones were
/// cutting Cornelius off.
fn territory_move(ctx: &Ctx, bits: &Bits, st: &State, blocked: &CellSet, k: usize) -> Dir {
    let snake = &st.snakes[k];
    let longest_other = st
        .snakes
        .iter()
        .enumerate()
        .filter(|&(j, s)| j != k && s.alive)
        .map(|(_, s)| s.len())
        .max()
        .unwrap_or(0);
    let hungry = snake.health < 50 || snake.len() <= longest_other + 1;
    let food_distance = |from: Cell| st.food.iter().map(|&f| ctx.distance(from, f)).min().unwrap_or(0);
    let here = food_distance(snake.head());

    // Everyone else's heads race from where they are now. The squares bodies
    // will still cover next turn, plus this snake's old head, are walls.
    let mut others = 0u128;
    for (j, other) in st.snakes.iter().enumerate() {
        if j != k && other.alive {
            others |= Bits::bit(other.head());
        }
    }
    let walls = blocked.low128() | Bits::bit(snake.head());

    let mut best = Dir::Up;
    let mut best_score = i32::MIN;
    for d in Dir::ALL {
        if st.is_fatal_given(ctx, blocked, k, d) {
            continue;
        }
        let target = match ctx.step(snake.head(), d) {
            Some(t) => t,
            None => continue,
        };
        // Two-sided race: this snake from `target` against all other heads.
        // Squares both reach on the same turn are nobody's.
        let mut mine = Bits::bit(target);
        let mut theirs = others & !mine;
        let mut taken = mine | theirs;
        let mut won = 0i32;
        while mine != 0 {
            let open = bits.full & !taken & !walls;
            let a = bits.expand(mine) & open;
            let b = bits.expand(theirs) & open;
            let tie = a & b;
            mine = a & !tie;
            theirs = b & !tie;
            taken |= a | b;
            won += mine.count_ones() as i32;
        }
        let mut score = won;
        for (j, other) in st.snakes.iter().enumerate() {
            if j != k && other.alive && other.len() >= snake.len() && ctx.distance(other.head(), target) == 1 {
                score -= PREDICT_HEAD_RISK;
            }
        }
        if hungry && !st.food.is_empty() && food_distance(target) < here {
            score += PREDICT_FOOD;
        }
        if score > best_score {
            best_score = score;
            best = d;
        }
    }
    best
}

/// How an opponent that isn't being searched moves: somewhere safe and roomy,
/// away from heads that could beat them, towards food if they are hungry or
/// not the longest.
fn passive_move(ctx: &Ctx, st: &State, blocked: &CellSet, k: usize) -> Dir {
    let snake = &st.snakes[k];
    let longest_other = st
        .snakes
        .iter()
        .enumerate()
        .filter(|&(j, s)| j != k && s.alive)
        .map(|(_, s)| s.len())
        .max()
        .unwrap_or(0);
    let hungry = snake.health < 50 || snake.len() <= longest_other + 1;
    let food_distance = |from: Cell| {
        st.food
            .iter()
            .map(|&f| ctx.distance(from, f))
            .min()
            .unwrap_or(0)
    };
    let here = food_distance(snake.head());
    let mut best = Dir::Up;
    let mut best_score = i32::MIN;
    for d in Dir::ALL {
        if st.is_fatal_given(ctx, blocked, k, d) {
            continue;
        }
        let target = match ctx.step(snake.head(), d) {
            Some(t) => t,
            None => continue,
        };
        let mut score = 0;
        for n in ctx.neighbours(target) {
            if !blocked.has(n) {
                score += 10;
            }
        }
        for (j, other) in st.snakes.iter().enumerate() {
            if j != k
                && other.alive
                && other.len() >= snake.len()
                && ctx.distance(other.head(), target) == 1
            {
                score -= 25;
            }
        }
        if hungry && !st.food.is_empty() && food_distance(target) < here {
            score += 15;
        }
        if score > best_score {
            best_score = score;
            best = d;
        }
    }
    best
}

/// How much being `lead` segments longer than the longest opponent is worth.
/// Segments count most while catching up (a shorter snake loses every
/// head-to-head), still count while barely ahead, and past a lead of two are
/// worth little, so Cornelius stops chasing food and plays for space instead.
fn length_value(lead: i32) -> f64 {
    let lead = lead.clamp(-10, 10) as f64;
    if lead <= 0.0 {
        40.0 * lead
    } else if lead <= 2.0 {
        25.0 * lead
    } else {
        50.0 + 4.0 * (lead - 2.0)
    }
}

/// How much each square of distance to the nearest food costs. `spare` is the
/// health Cornelius would have left on arriving at the nearest food.
///
/// Chasing food harder the further behind Cornelius is was tried (1.5 per
/// square rising to 5 at five behind) and lost clearly in the arena: 35% wins
/// against 57.5% for this version in the same games.
fn appetite(lead: i32, spare: i32) -> f64 {
    let mut appetite: f64 = match lead {
        i32::MIN..=0 => 1.5,
        1..=2 => 0.75,
        _ => 0.15,
    };
    if spare < 35 {
        appetite = appetite.max(2.5);
    }
    if spare < 15 {
        appetite = 5.0;
    }
    appetite
}

/// Working memory for [`evaluate`], kept between calls so scoring a position
/// allocates nothing.
pub struct Scratch {
    /// Turns until each cell is empty.
    free_at: Vec<u16>,
    food: CellSet,
    owner: Vec<i8>,
    claim: Vec<i8>,
    tied: Vec<bool>,
    touched: Vec<Cell>,
    frontier: Vec<Cell>,
    /// `seen[c] == stamp` marks a cell seen in the current flood fill.
    seen: Vec<u32>,
    stamp: u32,
    queue: std::collections::VecDeque<(Cell, u16)>,
    cost: Vec<i32>,
    heap: std::collections::BinaryHeap<std::cmp::Reverse<(i32, u16, Cell)>>,
    /// Per snake: squares reached first (hazard squares count a quarter).
    territory: Vec<f64>,
    /// Per snake: turns to the nearest food it reaches first.
    territory_food: Vec<Option<u16>>,
    /// Per snake: squares owned so far in `territory`.
    owned: Vec<usize>,
    /// `fill`: squares found covered by a body, by the turn they empty.
    waiting: std::collections::BinaryHeap<std::cmp::Reverse<(u16, Cell)>>,
    /// `territory`: the same, with the snake that found them.
    waiting_claims: std::collections::BinaryHeap<std::cmp::Reverse<(u16, Cell, i8)>>,
    /// Bit-board versions (see [`Bits`]): squares covered by a body now,
    occupied: u128,
    /// the squares that empty after exactly `t` turns, at index `t`,
    release: Vec<u128>,
    /// and food squares.
    food_bits: u128,
}

impl Scratch {
    pub fn new(cells: usize) -> Scratch {
        Scratch {
            free_at: vec![0; cells],
            food: CellSet::new(),
            owner: vec![0; cells],
            claim: vec![0; cells],
            tied: vec![false; cells],
            touched: Vec::with_capacity(cells),
            frontier: Vec::with_capacity(cells),
            seen: vec![0; cells],
            stamp: 0,
            queue: std::collections::VecDeque::with_capacity(cells),
            cost: vec![0; cells],
            heap: std::collections::BinaryHeap::with_capacity(cells),
            territory: Vec::new(),
            territory_food: Vec::new(),
            owned: Vec::new(),
            waiting: std::collections::BinaryHeap::with_capacity(cells),
            waiting_claims: std::collections::BinaryHeap::with_capacity(cells),
            occupied: 0,
            release: Vec::new(),
            food_bits: 0,
        }
    }
}

/// The bit masks to score with, if this board and these rules allow them:
/// boards of at most 128 squares without wrapping, and not in royale or
/// constrictor (whose room counting works differently).
fn fast_bits(ctx: &Ctx) -> Option<Bits> {
    match ctx.bits {
        Some(b) if !wait_for_bodies(ctx) && !ctx.rules.constrictor => Some(b),
        _ => None,
    }
}

/// The bit-board part of [`prepare`]; needs `free_at` filled in first.
fn prepare_bits(st: &State, scratch: &mut Scratch) {
    let Scratch {
        free_at,
        occupied,
        release,
        food_bits,
        ..
    } = scratch;
    *occupied = 0;
    release.clear();
    for snake in st.snakes.iter().filter(|s| s.alive) {
        for &c in snake.body.iter() {
            let t = free_at[c as usize] as usize;
            if release.len() <= t {
                release.resize(t + 1, 0);
            }
            release[t] |= Bits::bit(c);
            *occupied |= Bits::bit(c);
        }
    }
    *food_bits = 0;
    for &f in &st.food {
        *food_bits |= Bits::bit(f);
    }
}

/// The most snakes [`territory_bits`] handles; with more, the square by square
/// [`territory`] is used.
const MAX_BIT_SNAKES: usize = 8;

/// [`territory`], computed with bit masks. Gives exactly the same results.
fn territory_bits(bits: &Bits, st: &State, scratch: &mut Scratch) {
    let n = st.snakes.len();
    debug_assert!(n <= MAX_BIT_SNAKES);
    // Living snakes, longest first (a stable sort, though order within a
    // length doesn't matter).
    let mut order = [0usize; MAX_BIT_SNAKES];
    let mut m = 0;
    for (k, snake) in st.snakes.iter().enumerate() {
        if snake.alive {
            order[m] = k;
            m += 1;
        }
    }
    let order = &mut order[..m];
    order.sort_by(|&a, &b| st.snakes[b].len().cmp(&st.snakes[a].len()));
    // `group[p]`: where the run of snakes as long as `order[p]` ends.
    let mut group_end = [0usize; MAX_BIT_SNAKES];
    for p in (0..m).rev() {
        group_end[p] = if p + 1 < m && st.snakes[order[p + 1]].len() == st.snakes[order[p]].len() {
            group_end[p + 1]
        } else {
            p + 1
        };
    }

    let mut frontier = [0u128; MAX_BIT_SNAKES];
    let mut reach = [0u128; MAX_BIT_SNAKES];
    let mut plain = [0u32; MAX_BIT_SNAKES];
    let mut hazardous = [0u32; MAX_BIT_SNAKES];
    let mut food_turn: [Option<u16>; MAX_BIT_SNAKES] = [None; MAX_BIT_SNAKES];
    let mut taken = 0u128;
    for (p, &k) in order.iter().enumerate() {
        frontier[p] = Bits::bit(st.snakes[k].head());
        taken |= frontier[p];
    }

    let food = scratch.food_bits;
    let mut blocked = scratch.occupied;
    let mut turn = 0usize;
    loop {
        let mut any = 0u128;
        for f in &frontier[..m] {
            any |= f;
        }
        if any == 0 {
            break;
        }
        turn += 1;
        if let Some(&r) = scratch.release.get(turn) {
            blocked &= !r;
        }
        let open = bits.full & !taken & !blocked;
        for p in 0..m {
            reach[p] = bits.expand(frontier[p]) & open;
        }
        // A square reached by one snake of the greatest length reaching it is
        // that snake's; reached by two of that length, it is nobody's.
        let mut settled = 0u128;
        let mut p = 0;
        while p < m {
            let end = group_end[p];
            let mut once = 0u128;
            let mut twice = 0u128;
            for &r in &reach[p..end] {
                twice |= once & r;
                once |= r;
            }
            for q in p..end {
                let won = reach[q] & !twice & !settled;
                frontier[q] = won;
                if won != 0 {
                    let h = (won & bits.hazard).count_ones();
                    plain[q] += won.count_ones() - h;
                    hazardous[q] += h;
                    if food_turn[q].is_none() && won & food != 0 {
                        food_turn[q] = Some(turn as u16);
                    }
                }
            }
            settled |= once;
            p = end;
        }
        taken |= settled;
    }

    let Scratch {
        territory,
        territory_food,
        ..
    } = scratch;
    territory.clear();
    territory.resize(n, 0.0);
    territory_food.clear();
    territory_food.resize(n, None);
    for (p, &k) in order.iter().enumerate() {
        // Whole and quarter squares add up exactly in floating point, so this
        // equals adding them one square at a time.
        territory[k] = plain[p] as f64 + 0.25 * hazardous[p] as f64;
        territory_food[k] = food_turn[p];
    }
}

/// [`fill`], computed with bit masks. `space` is exact below `cap`; at or
/// above it, it may be larger than `fill` would say (only whether it reaches
/// the cap matters then).
fn fill_bits(bits: &Bits, st: &State, k: usize, scratch: &Scratch, cap: usize) -> Fill {
    let seen_start = Bits::bit(st.snakes[k].head());
    let mut seen = seen_start;
    let mut frontier = seen_start;
    let mut blocked = scratch.occupied;
    let mut result = Fill {
        space: 1,
        food: None,
    };
    let mut turn = 0usize;
    loop {
        turn += 1;
        if let Some(&r) = scratch.release.get(turn) {
            blocked &= !r;
        }
        let new = bits.expand(frontier) & !blocked & !seen;
        if new == 0 {
            return result;
        }
        seen |= new;
        result.space += new.count_ones() as usize;
        if result.food.is_none() && new & scratch.food_bits != 0 {
            result.food = Some(turn as u16);
        }
        if result.space >= cap {
            return result;
        }
        frontier = new;
    }
}

/// Fills in when each square will be empty and where the food is. Body
/// segment `i` of a snake of length `n` is gone after `n - i` moves;
/// constrictor bodies never leave.
fn prepare(ctx: &Ctx, st: &State, scratch: &mut Scratch) {
    scratch.free_at.iter_mut().for_each(|f| *f = 0);
    for snake in st.snakes.iter().filter(|s| s.alive) {
        let n = snake.len();
        for (i, &c) in snake.body.iter().enumerate() {
            let t = if ctx.rules.constrictor {
                u16::MAX
            } else {
                (n - i) as u16
            };
            let slot = &mut scratch.free_at[c as usize];
            if t > *slot {
                *slot = t;
            }
        }
    }
    scratch.food = CellSet::new();
    for &f in &st.food {
        scratch.food.insert(f);
    }
}

/// Scores a position from Cornelius's side. Cornelius is alive.
pub fn evaluate(ctx: &Ctx, st: &State, opponents_at_root: usize, scratch: &mut Scratch) -> f64 {
    evaluate_with(ctx, st, opponents_at_root, scratch, fast_bits(ctx))
}

/// [`evaluate`], counting room and territory with `bits` if given, or square
/// by square if not (both give the same score).
fn evaluate_with(ctx: &Ctx, st: &State, opponents_at_root: usize, scratch: &mut Scratch, bits: Option<Bits>) -> f64 {
    // Bit boards count up to `MAX_BIT_SNAKES` snakes.
    let bits = bits.filter(|_| st.snakes.len() <= MAX_BIT_SNAKES);
    prepare(ctx, st, scratch);
    if bits.is_some() {
        prepare_bits(st, scratch);
    }
    let fill = |st: &State, k: usize, scratch: &mut Scratch, cap: usize| match &bits {
        Some(b) => fill_bits(b, st, k, scratch, cap),
        None => fill(ctx, st, k, scratch, cap),
    };

    let me = &st.snakes[0];
    let my_len = me.len() as i32;
    match &bits {
        Some(b) => territory_bits(b, st, scratch),
        None => territory(ctx, st, scratch),
    }

    let mut score = 0.0;

    // Territory: squares Cornelius reaches first, and fewer for the others.
    let mut alive_opponents = 0;
    let mut others = 0.0;
    let mut lead = i32::MAX;
    for (k, snake) in st.snakes.iter().enumerate().skip(1) {
        if snake.alive {
            alive_opponents += 1;
            others += scratch.territory[k];
            lead = lead.min(my_len - snake.len() as i32);
        }
    }
    let other_weight = if opponents_at_root <= 1 { 0.5 } else { 0.2 };
    score += scratch.territory[0] - other_weight * others;

    // Fewer opponents.
    score += KILL * (opponents_at_root.saturating_sub(alive_opponents)) as f64;

    // Length compared with the longest opponent.
    if alive_opponents == 0 {
        lead = 3;
    }
    score += length_value(lead);

    // Room to live.
    let mine = fill(st, 0, scratch, usize::MAX);
    if (mine.space as i32) < my_len {
        score += TRAPPED + 1_000.0 * mine.space as f64;
    }
    for (k, snake) in st.snakes.iter().enumerate().skip(1) {
        if snake.alive && fill(st, k, scratch, snake.len()).space < snake.len() {
            score += OPPONENT_TRAPPED;
        }
    }

    // Food and health. Health is worth keeping (hazards drain it), and more so
    // once it runs low.
    if !ctx.rules.constrictor {
        let health = me.health;
        // Health it costs to reach the nearest food, hazards included.
        let cost = if ctx.any_hazards {
            food_cost(ctx, st, scratch)
        } else {
            mine.food.map(|d| d as i32)
        };
        let spare = cost.map_or(health - 25, |c| health - c);
        let appetite = appetite(lead, spare);
        // Only while there is food: eating the last one must not look like
        // being as far as possible from food.
        if !st.food.is_empty() {
            let distance = scratch.territory_food[0]
                .or(mine.food)
                .map_or(15, |d| d.min(15));
            score -= appetite * distance as f64;
        }
        let starving = match cost {
            Some(c) => c >= health,
            None => health < 25,
        };
        if starving {
            score += STARVING;
        }
        score -= (100 - health) as f64 * 0.3;
        if health < 50 {
            score -= (50 - health) as f64;
        }
    }

    // Heads two squares apart can meet next turn.
    let my_head = me.head();
    for other in st.snakes.iter().skip(1).filter(|s| s.alive) {
        if ctx.distance(other.head(), my_head) == 2 {
            let their_len = other.len() as i32;
            score += if their_len > my_len {
                -600.0
            } else if their_len == my_len {
                -300.0
            } else {
                20.0
            };
        }
    }

    // Standing in hazard costs more the less health there is to spare.
    let stacks = ctx.hazard(my_head);
    if stacks > 0 {
        let damage = (ctx.rules.hazard_damage * stacks) as f64;
        score -= damage * 2.0 * (100.0 / me.health.max(1) as f64);
    }

    score
}

/// All snakes race outward at once. A square reached first by one snake
/// belongs to it; squares reached at the same time go to the longer snake, or
/// to nobody if they are the same length. A square still covered by a body
/// when a snake reaches it is claimed once it empties, if that snake owns
/// enough room to spend the turns until then. Fills `scratch.territory` and
/// `scratch.territory_food`.
fn territory(ctx: &Ctx, st: &State, scratch: &mut Scratch) {
    const UNCLAIMED: i8 = -1;
    const CONTESTED: i8 = -2;

    /// Snake `k` reaches square `i` this turn.
    fn propose(st: &State, i: usize, k: i8, claim: &mut [i8], tied: &mut [bool], touched: &mut Vec<Cell>) {
        let current = claim[i];
        if current == UNCLAIMED {
            claim[i] = k;
            tied[i] = false;
            touched.push(i as Cell);
        } else if current != k {
            let mine = st.snakes[k as usize].len();
            let theirs = st.snakes[current as usize].len();
            if mine > theirs {
                claim[i] = k;
                tied[i] = false;
            } else if mine == theirs {
                tied[i] = true;
            }
        }
    }

    let Scratch {
        free_at,
        food,
        owner,
        claim,
        tied,
        touched,
        frontier,
        territory,
        territory_food,
        owned,
        waiting_claims,
        ..
    } = scratch;
    owner.iter_mut().for_each(|o| *o = UNCLAIMED);
    claim.iter_mut().for_each(|c| *c = UNCLAIMED);
    touched.clear();
    frontier.clear();
    waiting_claims.clear();
    territory.clear();
    territory.resize(st.snakes.len(), 0.0);
    territory_food.clear();
    territory_food.resize(st.snakes.len(), None);
    owned.clear();
    owned.resize(st.snakes.len(), 0);

    for (k, snake) in st.snakes.iter().enumerate() {
        if snake.alive {
            owner[snake.head() as usize] = k as i8;
            frontier.push(snake.head());
        }
    }

    let mut turn = 0u16;
    while !frontier.is_empty() || !waiting_claims.is_empty() {
        turn += 1;
        if turn as usize > ctx.cells() + 2 {
            break;
        }
        for &c in frontier.iter() {
            let k = owner[c as usize];
            for next in ctx.neighbours(c) {
                let i = next as usize;
                if owner[i] != UNCLAIMED {
                    continue;
                }
                if free_at[i] > turn {
                    // Covered now: this snake may claim it once it empties.
                    if wait_for_bodies(ctx) {
                        waiting_claims.push(std::cmp::Reverse((free_at[i], next, k)));
                    }
                    continue;
                }
                propose(st, i, k, claim, tied, touched);
            }
        }
        // Squares emptying this turn, next to a snake with room to wait.
        while let Some(&std::cmp::Reverse((free, c, k))) = waiting_claims.peek() {
            if free > turn {
                break;
            }
            waiting_claims.pop();
            let i = c as usize;
            if owner[i] == UNCLAIMED && owned[k as usize] + 1 >= free as usize {
                propose(st, i, k, claim, tied, touched);
            }
        }

        frontier.clear();
        for &c in touched.iter() {
            let i = c as usize;
            if tied[i] {
                owner[i] = CONTESTED;
            } else {
                let k = claim[i];
                owner[i] = k;
                frontier.push(c);
                let k = k as usize;
                owned[k] += 1;
                territory[k] += if ctx.hazard(c) > 0 { 0.25 } else { 1.0 };
                if territory_food[k].is_none() && food.has(c) {
                    territory_food[k] = Some(turn);
                }
            }
            claim[i] = UNCLAIMED;
        }
        touched.clear();
    }
}

/// The least health Cornelius must spend to reach any food: one per move,
/// plus hazard damage for each hazard square passed through (eating spares
/// the damage on the food's own square). `None` if no food is reachable.
fn food_cost(ctx: &Ctx, st: &State, scratch: &mut Scratch) -> Option<i32> {
    use std::cmp::Reverse;

    let Scratch {
        free_at,
        food,
        cost: best,
        heap,
        ..
    } = scratch;
    best.iter_mut().for_each(|b| *b = i32::MAX);
    heap.clear();
    let head = st.snakes[0].head();
    best[head as usize] = 0;
    // (cost, moves taken, cell)
    heap.push(Reverse((0i32, 0u16, head)));
    while let Some(Reverse((cost, moves, cell))) = heap.pop() {
        if cost > best[cell as usize] {
            continue;
        }
        if cell != head && food.has(cell) {
            return Some(cost);
        }
        for next in ctx.neighbours(cell) {
            let i = next as usize;
            if free_at[i] > moves + 1 {
                continue;
            }
            let damage = if food.has(next) {
                0
            } else {
                ctx.rules.hazard_damage * ctx.hazard(next)
            };
            let next_cost = cost + 1 + damage;
            if next_cost < best[i] {
                best[i] = next_cost;
                heap.push(Reverse((next_cost, moves + 1, next)));
            }
        }
    }
    None
}

struct Fill {
    /// Squares reachable, including the head's (stops counting at the cap).
    space: usize,
    /// Turns to the nearest reachable food.
    food: Option<u16>,
}

/// Squares snake `k` can reach, counting body segments as gone once they have
/// had time to move away. A square still covered when it is first reached
/// counts once it empties, if the snake has found enough room to spend the
/// turns until then (a body that retracts opens up what lies behind it).
/// Stops early once `cap` squares are found.
fn fill(ctx: &Ctx, st: &State, k: usize, scratch: &mut Scratch, cap: usize) -> Fill {
    use std::cmp::Reverse;

    let Scratch {
        free_at,
        food,
        seen,
        stamp,
        queue,
        waiting,
        ..
    } = scratch;
    *stamp = stamp.wrapping_add(1);
    if *stamp == 0 {
        seen.iter_mut().for_each(|s| *s = 0);
        *stamp = 1;
    }
    let stamp = *stamp;
    queue.clear();
    waiting.clear();
    let head = st.snakes[k].head();
    seen[head as usize] = stamp;
    queue.push_back((head, 0u16));
    let mut result = Fill {
        space: 1,
        food: None,
    };
    loop {
        while let Some((cell, turn)) = queue.pop_front() {
            for next in ctx.neighbours(cell) {
                let i = next as usize;
                if seen[i] == stamp {
                    continue;
                }
                if free_at[i] > turn + 1 {
                    if wait_for_bodies(ctx) {
                        waiting.push(Reverse((free_at[i], next)));
                    }
                    continue;
                }
                seen[i] = stamp;
                result.space += 1;
                if result.food.is_none() && food.has(next) {
                    result.food = Some(turn + 1);
                }
                if result.space >= cap {
                    return result;
                }
                queue.push_back((next, turn + 1));
            }
        }
        // Everything reachable now is found. The square that empties soonest
        // next to it is reachable too if there is room to wait for it.
        let mut opened = false;
        while let Some(Reverse((free, cell))) = waiting.pop() {
            if seen[cell as usize] == stamp {
                continue;
            }
            if result.space < free as usize {
                break;
            }
            seen[cell as usize] = stamp;
            result.space += 1;
            if result.space >= cap {
                return result;
            }
            queue.push_back((cell, free));
            opened = true;
            break;
        }
        if !opened {
            return result;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Rules, Snake};
    use crate::Coord;

    fn ctx(size: i32) -> Ctx {
        Ctx::new(
            size,
            size,
            Rules {
                wrapped: false,
                constrictor: false,
                hazard_damage: 14,
                royale: false,
            },
            &[],
        )
    }

    fn snake(ctx: &Ctx, body: &[(i32, i32)], health: i32) -> Snake {
        Snake {
            body: body
                .iter()
                .map(|&(x, y)| ctx.cell(Coord { x, y }).unwrap())
                .collect(),
            health,
            alive: true,
        }
    }

    /// A board of any shape with royale rules (and no hazards yet).
    fn board_ctx(width: i32, height: i32) -> Ctx {
        Ctx::new(
            width,
            height,
            Rules {
                wrapped: false,
                constrictor: false,
                hazard_damage: 14,
                royale: true,
            },
            &[],
        )
    }

    /// The split board of `counts_room_behind_a_body_that_moves_away`.
    fn split_board(c: &Ctx) -> State {
        State {
            snakes: vec![
                snake(c, &[(0, 1), (0, 0), (1, 0)], 100),
                snake(
                    c,
                    &[(4, 0), (3, 0), (3, 1), (3, 2), (4, 2), (5, 2), (6, 2), (6, 1), (6, 0)],
                    100,
                ),
            ],
            food: vec![],
        }
    }

    #[test]
    fn standard_keeps_counting_room_as_before() {
        // Waiting for bodies to move away tested worse in standard, so there
        // only the 9 squares reachable now count.
        let c = Ctx::new(
            7,
            3,
            Rules {
                wrapped: false,
                constrictor: false,
                hazard_damage: 14,
                royale: false,
            },
            &[],
        );
        assert_eq!(room(&c, &split_board(&c)), 9);
    }

    /// The room snake 0 has, as the evaluation counts it.
    fn room(ctx: &Ctx, st: &State) -> usize {
        let mut scratch = Scratch::new(ctx.cells());
        prepare(ctx, st, &mut scratch);
        fill(ctx, st, 0, &mut scratch, usize::MAX).space
    }

    #[test]
    fn counts_room_behind_a_body_that_moves_away() {
        // A 7x3 board split down x = 3 by the other snake's body. Those
        // segments are near its head, so they only empty after 6-8 turns, long
        // after Cornelius first reaches them. Cornelius has the 9 squares on
        // the left, enough to wait, so the right side counts too (royale).
        let c = board_ctx(7, 3);
        assert_eq!(room(&c, &split_board(&c)), 21);
    }

    #[test]
    fn does_not_count_room_it_cannot_wait_for() {
        // Cornelius has 3 squares in the left column. The body beside them
        // only empties after 5-7 turns: too long to wait in 3 squares.
        let c = board_ctx(4, 3);
        let st = State {
            snakes: vec![
                snake(&c, &[(0, 1), (0, 0)], 100),
                snake(
                    &c,
                    &[(2, 0), (1, 0), (1, 1), (1, 2), (2, 2), (3, 2), (3, 1), (3, 0)],
                    100,
                ),
            ],
            food: vec![],
        };
        assert_eq!(room(&c, &st), 3);
    }

    /// Random games: every snake makes a random move that isn't certainly
    /// fatal, and food appears now and then. Calls `check` on every position
    /// where snake 0 is still alive.
    fn random_positions(ctx: &Ctx, snakes: usize, games: usize, seed: u64, mut check: impl FnMut(&State)) {
        let mut rng = seed | 1;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let w = ctx.width;
        let h = ctx.height;
        let starts = [(1, 1), (w - 2, h - 2), (1, h - 2), (w - 2, 1), (w / 2, 1), (w / 2, h - 2)];
        for _ in 0..games {
            let mut st = State {
                snakes: starts[..snakes]
                    .iter()
                    .map(|&p| snake(ctx, &[p, p, p], 100))
                    .collect(),
                food: vec![ctx.cell(Coord { x: w / 2, y: h / 2 }).unwrap()],
            };
            for _ in 0..300 {
                if !st.snakes[0].alive {
                    break;
                }
                check(&st);
                let blocked = st.blocked();
                let moves: Vec<Dir> = (0..st.snakes.len())
                    .map(|k| {
                        let safe: Vec<Dir> = Dir::ALL
                            .iter()
                            .copied()
                            .filter(|&d| !st.snakes[k].alive || !st.is_fatal_given(ctx, &blocked, k, d))
                            .collect();
                        if safe.is_empty() {
                            Dir::Up
                        } else {
                            safe[next() as usize % safe.len()]
                        }
                    })
                    .collect();
                st.step(ctx, &moves);
                if next() % 6 == 0 {
                    let c = (next() % ctx.cells() as u64) as Cell;
                    if !st.blocked_next(c) && !st.food.contains(&c) {
                        st.food.push(c);
                    }
                }
            }
        }
    }

    #[test]
    fn bit_boards_score_exactly_like_square_by_square() {
        let mut hazards = Vec::new();
        for y in 0..11 {
            for x in 0..11 {
                if x <= 1 || y >= 9 {
                    hazards.push(Coord { x, y });
                }
            }
        }
        let rules = Rules {
            wrapped: false,
            constrictor: false,
            hazard_damage: 14,
            royale: false,
        };
        let boards = [
            Ctx::new(11, 11, rules, &[]),
            Ctx::new(7, 7, rules, &[]),
            Ctx::new(11, 11, rules, &hazards),
            Ctx::new(9, 13, rules, &[]),
        ];
        let mut checked = 0;
        for (b, c) in boards.iter().enumerate() {
            let bits = fast_bits(c).expect("small boards use bit masks");
            for snakes in [1, 2, 3, 4] {
                random_positions(c, snakes, 30, 0x9e37_79b9 + (b * 10 + snakes) as u64, |st| {
                    let opponents = st.alive_opponents().max(1);
                    let mut a = Scratch::new(c.cells());
                    let mut s = Scratch::new(c.cells());
                    let fast = evaluate_with(c, st, opponents, &mut a, Some(bits));
                    let slow = evaluate_with(c, st, opponents, &mut s, None);
                    assert_eq!(fast.to_bits(), slow.to_bits(), "{fast} vs {slow} in {st:?}");
                    assert_eq!(a.territory, s.territory);
                    assert_eq!(a.territory_food, s.territory_food);
                    for k in 0..st.snakes.len() {
                        if st.snakes[k].alive {
                            let f = fill_bits(&bits, st, k, &a, usize::MAX);
                            let g = fill(c, st, k, &mut s, usize::MAX);
                            assert_eq!((f.space, f.food), (g.space, g.food));
                        }
                    }
                    checked += 1;
                });
            }
        }
        assert!(checked > 10_000, "only {} positions", checked);
    }

    #[test]
    fn royale_and_wrapped_boards_count_square_by_square() {
        assert!(fast_bits(&board_ctx(11, 11)).is_none());
        let wrapped = Rules {
            wrapped: true,
            constrictor: false,
            hazard_damage: 14,
            royale: false,
        };
        assert!(fast_bits(&Ctx::new(11, 11, wrapped, &[])).is_none());
        assert!(fast_bits(&ctx(19)).is_none());
        assert!(fast_bits(&ctx(11)).is_some());
    }

    fn best(ctx: &Ctx, st: &State) -> Dir {
        search(ctx, st, Duration::from_millis(100)).unwrap().best
    }

    #[test]
    fn plays_the_only_safe_move() {
        // Cornelius is in a one-square-wide lane between the wall and a long
        // opponent: left is the wall, right is a body, down is their own neck.
        let c = ctx(11);
        let st = State {
            snakes: vec![
                snake(&c, &[(0, 4), (0, 3), (0, 2), (0, 1)], 100),
                snake(
                    &c,
                    &[(2, 7), (1, 7), (1, 6), (1, 5), (1, 4), (1, 3), (1, 2), (1, 1), (1, 0)],
                    100,
                ),
            ],
            food: vec![],
        };
        assert_eq!(best(&c, &st), Dir::Up);
    }

    #[test]
    fn goes_for_close_food_when_behind() {
        let c = ctx(11);
        let st = State {
            snakes: vec![
                snake(&c, &[(5, 5), (5, 4), (5, 3)], 60),
                snake(&c, &[(9, 9), (9, 8), (9, 7), (9, 6), (9, 5)], 100),
            ],
            food: vec![c.cell(Coord { x: 3, y: 5 }).unwrap()],
        };
        assert_eq!(best(&c, &st), Dir::Left);
    }

    #[test]
    fn avoids_head_to_head_with_a_longer_snake() {
        let c = ctx(11);
        let st = State {
            snakes: vec![
                snake(&c, &[(5, 5), (5, 4), (5, 3)], 100),
                snake(&c, &[(5, 7), (5, 8), (5, 9), (5, 10), (6, 10)], 100),
            ],
            food: vec![],
        };
        assert_ne!(best(&c, &st), Dir::Up);
    }

    #[test]
    fn respects_the_time_budget() {
        let c = ctx(11);
        let st = State {
            snakes: vec![
                snake(&c, &[(1, 1), (1, 1), (1, 1)], 100),
                snake(&c, &[(9, 9), (9, 9), (9, 9)], 100),
                snake(&c, &[(1, 9), (1, 9), (1, 9)], 100),
                snake(&c, &[(9, 1), (9, 1), (9, 1)], 100),
            ],
            food: vec![c.cell(Coord { x: 5, y: 5 }).unwrap()],
        };
        let started = Instant::now();
        let outcome = search(&c, &st, Duration::from_millis(80)).unwrap();
        assert!(started.elapsed() < Duration::from_millis(120));
        assert!(outcome.depth >= 2, "only reached depth {}", outcome.depth);
    }
}
