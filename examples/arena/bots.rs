//! Opponents with different styles, so Cornelius isn't only tested against
//! themselves. Each looks at the board from its own side (snake 0 is itself)
//! and never makes a move that certainly kills it if it has another.
//!
//! * `random`: any safe move.
//! * `hungry`: always heads for the nearest food it can reach.
//! * `bully`: chases the heads of shorter snakes to win head-to-heads;
//!   eats when it has nobody to bully or is getting hungry.
//! * `spacey`: keeps as much room as possible and stays short, eating only
//!   when health runs low.
//! * `tailchaser`: circles its own tail to stay safe, eating when hungry.
//! * `straight`: keeps going the way it is heading until it has to turn.
//! * `edger`: runs along the walls, eating when hungry.

use std::collections::VecDeque;

use cornelius_codes::sim::{Cell, CellSet, Ctx, Dir, State};

use crate::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bot {
    Random,
    Hungry,
    Bully,
    Spacey,
    TailChaser,
    Straight,
    Edger,
}

impl Bot {
    pub fn parse(name: &str) -> Option<Bot> {
        Some(match name {
            "random" => Bot::Random,
            "hungry" => Bot::Hungry,
            "bully" => Bot::Bully,
            "spacey" => Bot::Spacey,
            "tailchaser" => Bot::TailChaser,
            "straight" => Bot::Straight,
            "edger" => Bot::Edger,
            _ => return None,
        })
    }

    pub fn choose(self, ctx: &Ctx, st: &State, rng: &mut Rng) -> Dir {
        let options = options(ctx, st);
        if options.is_empty() {
            return Dir::Up;
        }
        match self {
            Bot::Random => options[rng.below(options.len())].0,
            Bot::Hungry => hungry(ctx, st, &options),
            Bot::Bully => bully(ctx, st, &options),
            Bot::Spacey => {
                if st.snakes[0].health < 30 {
                    hungry(ctx, st, &options)
                } else {
                    // Most room; avoid growing.
                    best_by(&options, |&(_, c)| {
                        space(ctx, st, c) as i32 * 4 - if st.has_food(c) { 3 } else { 0 }
                    })
                }
            }
            Bot::TailChaser => {
                if st.snakes[0].health < 40 {
                    hungry(ctx, st, &options)
                } else {
                    tail_chase(ctx, st, &options)
                }
            }
            Bot::Straight => {
                // The way it is heading: from the neck to the head.
                let me = &st.snakes[0];
                let heading = me.body.get(1).and_then(|&neck| {
                    Dir::ALL
                        .iter()
                        .copied()
                        .find(|&d| ctx.step(neck, d) == Some(me.head()))
                });
                match heading {
                    Some(h) if options.iter().any(|&(d, _)| d == h) => h,
                    _ => options[rng.below(options.len())].0,
                }
            }
            Bot::Edger => {
                if st.snakes[0].health < 30 {
                    hungry(ctx, st, &options)
                } else {
                    // Closest to a wall; most room breaks ties.
                    best_by(&options, |&(_, c)| {
                        let p = ctx.coord(c);
                        let to_wall = p.x.min(p.y).min(ctx.width - 1 - p.x).min(ctx.height - 1 - p.y);
                        -to_wall * 100 + space(ctx, st, c).min(50) as i32
                    })
                }
            }
        }
    }
}

/// Moves that don't certainly kill snake 0, with the square each leads to.
/// Squares a longer-or-equal head could also move into are dropped while any
/// others remain, and so are squares with less room than the snake's length.
fn options(ctx: &Ctx, st: &State) -> Vec<(Dir, Cell)> {
    let blocked = st.blocked();
    let me = &st.snakes[0];
    let safe: Vec<(Dir, Cell)> = Dir::ALL
        .iter()
        .filter(|&&d| !st.is_fatal_given(ctx, &blocked, 0, d))
        .filter_map(|&d| ctx.step(me.head(), d).map(|c| (d, c)))
        .collect();
    let calm: Vec<(Dir, Cell)> = safe
        .iter()
        .copied()
        .filter(|&(_, c)| {
            !st.snakes.iter().skip(1).any(|o| {
                o.alive && o.len() >= me.len() && ctx.distance(o.head(), c) == 1
            })
        })
        .collect();
    let calm = if calm.is_empty() { safe } else { calm };
    let roomy: Vec<(Dir, Cell)> = calm
        .iter()
        .copied()
        .filter(|&(_, c)| space(ctx, st, c) >= me.len())
        .collect();
    if roomy.is_empty() {
        calm
    } else {
        roomy
    }
}

fn best_by(options: &[(Dir, Cell)], mut score: impl FnMut(&(Dir, Cell)) -> i32) -> Dir {
    options
        .iter()
        .max_by_key(|o| score(o))
        .map(|o| o.0)
        .unwrap_or(Dir::Up)
}

/// Turns until each cell is empty (body segment `i` of `n` leaves after `n - i`).
fn free_at(ctx: &Ctx, st: &State) -> Vec<u16> {
    let mut free = vec![0u16; ctx.cells()];
    for s in st.snakes.iter().filter(|s| s.alive) {
        let n = s.len();
        for (i, &c) in s.body.iter().enumerate() {
            let t = (n - i) as u16;
            if t > free[c as usize] {
                free[c as usize] = t;
            }
        }
    }
    free
}

/// Squares reachable after moving the head to `from`.
fn space(ctx: &Ctx, st: &State, from: Cell) -> usize {
    let free = free_at(ctx, st);
    let mut seen = CellSet::new();
    seen.insert(from);
    let mut queue = VecDeque::from([(from, 1u16)]);
    let mut count = 1;
    while let Some((c, t)) = queue.pop_front() {
        for n in ctx.neighbours(c) {
            if !seen.has(n) && free[n as usize] <= t + 1 {
                seen.insert(n);
                count += 1;
                queue.push_back((n, t + 1));
            }
        }
    }
    count
}

/// Moves from `from` to the nearest cell satisfying `goal`, or `None`.
fn distance_to(ctx: &Ctx, st: &State, from: Cell, goal: impl Fn(Cell) -> bool) -> Option<u16> {
    let free = free_at(ctx, st);
    let mut seen = CellSet::new();
    seen.insert(from);
    let mut queue = VecDeque::from([(from, 0u16)]);
    while let Some((c, t)) = queue.pop_front() {
        if goal(c) {
            return Some(t);
        }
        for n in ctx.neighbours(c) {
            if !seen.has(n) && free[n as usize] <= t + 2 {
                seen.insert(n);
                queue.push_back((n, t + 1));
            }
        }
    }
    None
}

fn hungry(ctx: &Ctx, st: &State, options: &[(Dir, Cell)]) -> Dir {
    best_by(options, |&(_, c)| {
        let to_food = distance_to(ctx, st, c, |x| st.has_food(x)).map_or(1000, |d| d as i32);
        -to_food * 100 + space(ctx, st, c).min(50) as i32
    })
}

fn bully(ctx: &Ctx, st: &State, options: &[(Dir, Cell)]) -> Dir {
    let me = &st.snakes[0];
    let victim = st
        .snakes
        .iter()
        .skip(1)
        .filter(|o| o.alive && o.len() < me.len())
        .min_by_key(|o| ctx.distance(o.head(), me.head()));
    match victim {
        Some(v) if me.health >= 40 => best_by(options, |&(_, c)| {
            -ctx.distance(c, v.head()) * 10 + space(ctx, st, c).min(30) as i32
        }),
        _ => hungry(ctx, st, options),
    }
}

fn tail_chase(ctx: &Ctx, st: &State, options: &[(Dir, Cell)]) -> Dir {
    let tail = *st.snakes[0].body.back().expect("a body");
    best_by(options, |&(_, c)| {
        let to_tail = distance_to(ctx, st, c, |x| x == tail).map_or(1000, |d| d as i32);
        // Food makes the tail stay put for a turn; avoid it while chasing.
        -to_tail * 10 - if st.has_food(c) { 5 } else { 0 }
    })
}
