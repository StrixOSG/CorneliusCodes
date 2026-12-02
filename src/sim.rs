//! A fast copy of the Battlesnake rules, so Cornelius can imagine the future.
//!
//! The board is flattened into cells numbered `y * width + x`, and a turn is
//! played the same way the official rules engine plays it:
//!
//! 1. every snake moves its head (off the board means eliminated),
//! 2. every snake loses one health,
//! 3. hazards hurt snakes standing in them (unless they are eating there),
//! 4. snakes on food eat it: full health and one segment longer,
//! 5. snakes out of health, or whose head hit a body, or who lost a
//!    head-to-head are eliminated, all at the same time.

use std::collections::VecDeque;

use serde_json::Value;

use crate::{Board, Coord, Game};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    pub fn name(self) -> &'static str {
        match self {
            Dir::Up => "up",
            Dir::Down => "down",
            Dir::Left => "left",
            Dir::Right => "right",
        }
    }

    pub fn from_name(name: &str) -> Option<Dir> {
        Dir::ALL.iter().copied().find(|d| d.name() == name)
    }

    fn delta(self) -> (i32, i32) {
        match self {
            Dir::Up => (0, 1),
            Dir::Down => (0, -1),
            Dir::Left => (-1, 0),
            Dir::Right => (1, 0),
        }
    }
}

/// The parts of the ruleset that change how the game plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rules {
    /// The board edges connect to each other instead of being walls.
    pub wrapped: bool,
    /// Snakes grow every turn, so tails never move out of the way.
    pub constrictor: bool,
    /// Health lost per turn for each hazard on a square.
    pub hazard_damage: i32,
    /// Royale: a hazard border closes in during the game.
    pub royale: bool,
}

impl Rules {
    pub fn from_game(game: &Game) -> Rules {
        let name = game
            .ruleset
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("standard");
        let hazard_damage = game
            .ruleset
            .get("settings")
            .and_then(|settings| settings.get("hazardDamagePerTurn"))
            .and_then(Value::as_i64)
            .unwrap_or(14) as i32;

        Rules {
            wrapped: name.contains("wrapped"),
            constrictor: name.contains("constrictor"),
            hazard_damage,
            royale: name.contains("royale"),
        }
    }
}

pub type Cell = u16;

/// What stays the same while Cornelius looks ahead: the board's shape, the
/// rules and the hazards (which move far slower than the search looks).
pub struct Ctx {
    pub width: i32,
    pub height: i32,
    pub rules: Rules,
    /// Number of hazards stacked on each cell.
    pub hazards: Vec<u8>,
    /// Whether any cell has a hazard.
    pub any_hazards: bool,
    /// For each cell, the cell one step away in each of `Dir::ALL`, or `OFF`.
    steps: Vec<[Cell; 4]>,
    /// The board as bit masks, for boards small enough (and not wrapped).
    pub bits: Option<Bits>,
}

/// A small board (at most 128 squares, edges are walls) as bit masks: bit
/// `y * width + x` is the square at (x, y). Flood fills on these move a whole
/// frontier one step at a time instead of one square at a time.
#[derive(Clone, Copy, Debug)]
pub struct Bits {
    width: u32,
    /// Every square of the board.
    pub full: u128,
    /// Squares not in the leftmost column.
    not_left: u128,
    /// Squares not in the rightmost column.
    not_right: u128,
    /// Squares with at least one hazard.
    pub hazard: u128,
}

impl Bits {
    #[inline]
    pub fn bit(c: Cell) -> u128 {
        1u128 << c
    }

    /// Every square one step from a square in `set`.
    #[inline]
    pub fn expand(&self, set: u128) -> u128 {
        ((set << self.width)
            | (set >> self.width)
            | ((set & self.not_left) >> 1)
            | ((set & self.not_right) << 1))
            & self.full
    }
}

/// No cell: the step leaves the board.
const OFF: Cell = Cell::MAX;

impl Ctx {
    pub fn new(width: i32, height: i32, rules: Rules, hazards: &[Coord]) -> Ctx {
        let cells = (width * height).max(0) as usize;
        let mut ctx = Ctx {
            width,
            height,
            rules,
            hazards: vec![0; cells],
            any_hazards: false,
            steps: Vec::with_capacity(cells),
            bits: None,
        };
        for &h in hazards {
            if let Some(cell) = ctx.cell(h) {
                let stack = &mut ctx.hazards[cell as usize];
                *stack = stack.saturating_add(1);
                ctx.any_hazards = true;
            }
        }
        for cell in 0..cells {
            let c = ctx.coord(cell as Cell);
            let mut row = [OFF; 4];
            for (slot, dir) in row.iter_mut().zip(Dir::ALL) {
                let (dx, dy) = dir.delta();
                let mut next = Coord {
                    x: c.x + dx,
                    y: c.y + dy,
                };
                if rules.wrapped {
                    next.x = next.x.rem_euclid(width);
                    next.y = next.y.rem_euclid(height);
                }
                if let Some(n) = ctx.cell(next) {
                    *slot = n;
                }
            }
            ctx.steps.push(row);
        }
        if !rules.wrapped && cells > 0 && cells <= 128 && width > 0 {
            let mut bits = Bits {
                width: width as u32,
                full: 0,
                not_left: 0,
                not_right: 0,
                hazard: 0,
            };
            for cell in 0..cells {
                let b = Bits::bit(cell as Cell);
                let x = cell as i32 % width;
                bits.full |= b;
                if x != 0 {
                    bits.not_left |= b;
                }
                if x != width - 1 {
                    bits.not_right |= b;
                }
                if ctx.hazards[cell] > 0 {
                    bits.hazard |= b;
                }
            }
            ctx.bits = Some(bits);
        }
        ctx
    }

    pub fn cells(&self) -> usize {
        self.hazards.len()
    }

    /// The cell at `c`, or `None` if that is off the board.
    pub fn cell(&self, c: Coord) -> Option<Cell> {
        if c.x >= 0 && c.y >= 0 && c.x < self.width && c.y < self.height {
            Some((c.y * self.width + c.x) as Cell)
        } else {
            None
        }
    }

    pub fn coord(&self, cell: Cell) -> Coord {
        let i = cell as i32;
        Coord {
            x: i % self.width,
            y: i / self.width,
        }
    }

    /// The cell one step away, or `None` if that is off the board.
    pub fn step(&self, cell: Cell, dir: Dir) -> Option<Cell> {
        let next = self.steps[cell as usize][dir as usize];
        if next == OFF {
            None
        } else {
            Some(next)
        }
    }

    pub fn neighbours(&self, cell: Cell) -> impl Iterator<Item = Cell> + '_ {
        self.steps[cell as usize].iter().copied().filter(|&n| n != OFF)
    }

    /// Moves needed to get from `a` to `b` on an empty board.
    pub fn distance(&self, a: Cell, b: Cell) -> i32 {
        let (a, b) = (self.coord(a), self.coord(b));
        let mut dx = (a.x - b.x).abs();
        let mut dy = (a.y - b.y).abs();
        if self.rules.wrapped {
            dx = dx.min(self.width - dx);
            dy = dy.min(self.height - dy);
        }
        dx + dy
    }

    pub fn hazard(&self, cell: Cell) -> i32 {
        self.hazards[cell as usize] as i32
    }
}

/// The largest board the look-ahead handles (32x32).
pub const MAX_CELLS: usize = 1024;

/// A set of cells, as bits.
#[derive(Clone, Copy)]
pub struct CellSet([u64; MAX_CELLS / 64]);

impl CellSet {
    pub fn new() -> CellSet {
        CellSet([0; MAX_CELLS / 64])
    }

    pub fn has(&self, c: Cell) -> bool {
        (self.0[(c >> 6) as usize] >> (c & 63)) & 1 == 1
    }

    pub fn insert(&mut self, c: Cell) {
        self.0[(c >> 6) as usize] |= 1 << (c & 63);
    }

    /// The first 128 cells as one bit mask (for boards that fit in [`Bits`]).
    pub fn low128(&self) -> u128 {
        self.0[0] as u128 | (self.0.get(1).copied().unwrap_or(0) as u128) << 64
    }
}

impl Default for CellSet {
    fn default() -> CellSet {
        CellSet::new()
    }
}

#[derive(Debug)]
pub struct Snake {
    /// Head first.
    pub body: VecDeque<Cell>,
    pub health: i32,
    pub alive: bool,
}

// Written out so that `clone_from` reuses the body's memory: the search
// copies positions into the same buffers over and over.
impl Clone for Snake {
    fn clone(&self) -> Snake {
        Snake {
            body: self.body.clone(),
            health: self.health,
            alive: self.alive,
        }
    }

    fn clone_from(&mut self, source: &Snake) {
        self.body.clone_from(&source.body);
        self.health = source.health;
        self.alive = source.alive;
    }
}

impl Snake {
    pub fn head(&self) -> Cell {
        self.body[0]
    }

    pub fn len(&self) -> usize {
        self.body.len()
    }

    pub fn is_empty(&self) -> bool {
        self.body.is_empty()
    }

    /// Whether `cell` will still be covered by this snake after its next move.
    /// Every segment but the tail stays covered; so does the tail if the snake
    /// just ate (its last two segments are stacked).
    pub fn blocks_next(&self, cell: Cell) -> bool {
        let n = self.len();
        if n == 0 {
            return false;
        }
        let tail_stays = n >= 2 && self.body[n - 1] == self.body[n - 2];
        let keep = if tail_stays { n } else { n - 1 };
        self.body.iter().take(keep).any(|&c| c == cell)
    }
}

/// One moment of a game. Snake 0 is always Cornelius.
#[derive(Debug)]
pub struct State {
    pub snakes: Vec<Snake>,
    pub food: Vec<Cell>,
}

impl Clone for State {
    fn clone(&self) -> State {
        State {
            snakes: self.snakes.clone(),
            food: self.food.clone(),
        }
    }

    fn clone_from(&mut self, source: &State) {
        self.snakes.clone_from(&source.snakes);
        self.food.clone_from(&source.food);
    }
}

impl State {
    /// The board as the API sent it, with the snake `me_id` moved to the front.
    pub fn from_board(ctx: &Ctx, board: &Board, me_id: &str) -> Option<State> {
        if ctx.cells() > MAX_CELLS {
            return None;
        }
        let me = board.snakes.iter().find(|s| s.id == me_id)?;
        let others = board.snakes.iter().filter(|s| s.id != me_id);
        let snakes = std::iter::once(me)
            .chain(others)
            .map(|s| Snake {
                body: s.body.iter().filter_map(|&c| ctx.cell(c)).collect(),
                health: s.health,
                alive: true,
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if snakes.is_empty() || ctx.cell(me.head).is_none() {
            return None;
        }
        Some(State {
            snakes,
            food: board.food.iter().filter_map(|&f| ctx.cell(f)).collect(),
        })
    }

    pub fn alive_opponents(&self) -> usize {
        self.snakes.iter().skip(1).filter(|s| s.alive).count()
    }

    pub fn has_food(&self, cell: Cell) -> bool {
        self.food.contains(&cell)
    }

    /// Whether `cell` will still be covered by any snake after the next move.
    pub fn blocked_next(&self, cell: Cell) -> bool {
        self.snakes.iter().any(|s| s.alive && s.blocks_next(cell))
    }

    /// Every cell that will still be covered after the next move (see
    /// [`Snake::blocks_next`]), for answering many questions about one state.
    pub fn blocked(&self) -> CellSet {
        let mut set = CellSet::new();
        for snake in self.snakes.iter().filter(|s| s.alive) {
            let n = snake.len();
            if n == 0 {
                continue;
            }
            let tail_stays = n >= 2 && snake.body[n - 1] == snake.body[n - 2];
            let keep = if tail_stays { n } else { n - 1 };
            for &c in snake.body.iter().take(keep) {
                set.insert(c);
            }
        }
        set
    }

    /// Whether moving snake `k` in direction `dir` certainly eliminates it,
    /// whatever everyone else does: off the board, into a body, or out of health.
    pub fn is_fatal(&self, ctx: &Ctx, k: usize, dir: Dir) -> bool {
        self.is_fatal_given(ctx, &self.blocked(), k, dir)
    }

    /// [`State::is_fatal`], with `blocked` from [`State::blocked`].
    pub fn is_fatal_given(&self, ctx: &Ctx, blocked: &CellSet, k: usize, dir: Dir) -> bool {
        let snake = &self.snakes[k];
        let target = match ctx.step(snake.head(), dir) {
            Some(t) => t,
            None => return true,
        };
        if blocked.has(target) {
            return true;
        }
        if !ctx.rules.constrictor && !self.has_food(target) {
            let health = snake.health - 1 - ctx.rules.hazard_damage * ctx.hazard(target);
            if health <= 0 {
                return true;
            }
        }
        false
    }

    /// Plays one turn. `moves[k]` is snake `k`'s move; it is ignored for snakes
    /// that are already eliminated.
    pub fn step(&mut self, ctx: &Ctx, moves: &[Dir]) {
        let State { snakes, food } = self;

        // 1. Move.
        for (snake, &dir) in snakes.iter_mut().zip(moves) {
            if !snake.alive {
                continue;
            }
            match ctx.step(snake.head(), dir) {
                Some(next) => {
                    snake.body.push_front(next);
                    snake.body.pop_back();
                }
                None => snake.alive = false,
            }
        }

        // 2. Hunger. 3. Hazards (a snake eating in a hazard is spared).
        for snake in snakes.iter_mut().filter(|s| s.alive) {
            snake.health -= 1;
            let stacks = ctx.hazard(snake.head());
            if stacks > 0 && ctx.rules.hazard_damage > 0 && !food.contains(&snake.head()) {
                snake.health -= ctx.rules.hazard_damage * stacks;
                if snake.health <= 0 {
                    snake.health = 0;
                    snake.alive = false;
                }
            }
        }

        // 4. Eat (every snake whose head is on a food eats it), or grow every
        // turn in constrictor.
        if ctx.rules.constrictor {
            for snake in snakes.iter_mut().filter(|s| s.alive) {
                snake.health = 100;
                let tail = snake.body[snake.len() - 1];
                snake.body.push_back(tail);
            }
            food.clear();
        } else if !food.is_empty() {
            food.retain(|&f| {
                let mut eaten = false;
                for snake in snakes.iter_mut().filter(|s| s.alive && s.head() == f) {
                    eaten = true;
                    snake.health = 100;
                    let tail = snake.body[snake.len() - 1];
                    snake.body.push_back(tail);
                }
                !eaten
            });
        }

        // 5. Eliminate. Starved snakes go first and are no longer obstacles;
        // collisions are then decided for everyone at once.
        for snake in snakes.iter_mut() {
            if snake.alive && snake.health <= 0 {
                snake.alive = false;
            }
        }
        let mut doomed = Vec::new();
        for (i, snake) in snakes.iter().enumerate() {
            if !snake.alive {
                continue;
            }
            let head = snake.head();
            let collided = snakes.iter().enumerate().any(|(j, other)| {
                other.alive
                    && (other.body.iter().skip(1).any(|&c| c == head)
                        || (i != j && other.head() == head && snake.len() <= other.len()))
            });
            if collided {
                doomed.push(i);
            }
        }
        for i in doomed {
            snakes[i].alive = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn at(ctx: &Ctx, x: i32, y: i32) -> Cell {
        ctx.cell(Coord { x, y }).unwrap()
    }

    #[test]
    fn shorter_snake_loses_a_head_to_head() {
        let c = ctx(11);
        let mut st = State {
            snakes: vec![
                snake(&c, &[(4, 5), (3, 5), (2, 5)], 100),
                snake(&c, &[(6, 5), (7, 5), (8, 5), (9, 5)], 100),
            ],
            food: vec![],
        };
        st.step(&c, &[Dir::Right, Dir::Left]);
        assert!(!st.snakes[0].alive);
        assert!(st.snakes[1].alive);
    }

    #[test]
    fn equal_snakes_both_die_head_to_head() {
        let c = ctx(11);
        let mut st = State {
            snakes: vec![
                snake(&c, &[(4, 5), (3, 5), (2, 5)], 100),
                snake(&c, &[(6, 5), (7, 5), (8, 5)], 100),
            ],
            food: vec![],
        };
        st.step(&c, &[Dir::Right, Dir::Left]);
        assert!(!st.snakes[0].alive);
        assert!(!st.snakes[1].alive);
    }

    #[test]
    fn eating_grows_and_heals() {
        let c = ctx(11);
        let mut st = State {
            snakes: vec![snake(&c, &[(4, 5), (3, 5), (2, 5)], 40)],
            food: vec![at(&c, 5, 5)],
        };
        st.step(&c, &[Dir::Right]);
        assert_eq!(st.snakes[0].len(), 4);
        assert_eq!(st.snakes[0].health, 100);
        assert!(st.food.is_empty());
        // The tail stays put for one more turn.
        assert!(st.snakes[0].blocks_next(at(&c, 3, 5)));
    }

    #[test]
    fn can_follow_a_tail_but_not_a_fed_one() {
        let c = ctx(11);
        let st = State {
            snakes: vec![
                snake(&c, &[(4, 5), (4, 4), (3, 4), (3, 5)], 100),
                snake(&c, &[(8, 8), (8, 7), (8, 6), (8, 6)], 100),
            ],
            food: vec![],
        };
        // Cornelius's own tail moves out of the way.
        assert!(!st.is_fatal(&c, 0, Dir::Left));
        // The other snake just ate, so its tail stays for a turn.
        assert!(st.snakes[1].blocks_next(at(&c, 8, 6)));
    }

    #[test]
    fn walls_and_bodies_are_fatal() {
        let c = ctx(11);
        let st = State {
            snakes: vec![snake(&c, &[(0, 5), (1, 5), (2, 5)], 100)],
            food: vec![],
        };
        assert!(st.is_fatal(&c, 0, Dir::Left));
        assert!(st.is_fatal(&c, 0, Dir::Right));
        assert!(!st.is_fatal(&c, 0, Dir::Up));
    }

    #[test]
    fn starving_snakes_are_eliminated_unless_they_eat() {
        let c = ctx(11);
        let mut st = State {
            snakes: vec![
                snake(&c, &[(4, 5), (3, 5), (2, 5)], 1),
                snake(&c, &[(8, 8), (8, 7), (8, 6)], 1),
            ],
            food: vec![at(&c, 5, 5)],
        };
        st.step(&c, &[Dir::Right, Dir::Up]);
        assert!(st.snakes[0].alive);
        assert!(!st.snakes[1].alive);
    }
}
