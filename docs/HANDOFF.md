# Cornelius (strixcore): handoff notes

State as of 2026-12-02 ~18:40 UTC (12:40 owner-local). Written for the next Claude session working on
this repo. Read this before changing the snake's logic.

## The situation

- Battlesnake in Rust (Rocket). Owner's live snake is **strixcore** (author `strixos`).
  Profile: https://arena.battlesnake.com/battlesnakes/5efdfdec-99ea-40fc-9726-625993d2bc4c/profile
- **Pushing to `main` auto-deploys.** Only push changes that tested better (see "Rules
  for changes" below). The owner has authorised pushing when results justify it.
- Tournament on 2026-12-02 at 5pm owner-local time (UTC-6, so 23:00 UTC): Standard
  11x11, "first to 3" series, 6 entrants: Wascana Willy, Cosmic Nightmare, strixcore,
  dans-battlesnake, all day breakfast, Winter CMS. Priorities: **Standard (4-snake)
  and duels**. Royale and Constrictor don't matter for it; the owner doesn't want
  ladder-only optimisation unless it comes naturally.
- Live version: **`d009e65` search + territory-based opponent prediction** (`territory_move`,
  shipped ~22:15 UTC). Same-game test vs `d009e65` with snork Tree + Flood, 200 ms each,
  seeds 77 + 303: **14/40 wins, avg place 2.23 vs 6/40, 3.00**; sealed-in deaths ~t285 vs
  ~t195. No live record yet at ship time: compare its live 4-snake results with `d009e65`
  (16/30) and revert (`PREDICT_BY_TERRITORY = false`) if clearly worse. This same-game
  snork lineup (`search@200,<baseline>,snork Tree,snork Flood`) is the best local test found. Head `top-hat`, tail
  `coffee` (IDs verified on arena.battlesnake.com/customizations).

## Architecture (all in this repo)

| File | What it is |
|---|---|
| `src/sim.rs` | Fast copy of the official rules (move, hunger, hazard damage, eat, eliminate). Cells are `y*width+x`. `Ctx` = board shape, rules, hazards, precomputed neighbour table. `State` = snakes (0 is always Cornelius) + food. `CellSet` bitset. |
| `src/search.rs` | Iterative-deepening alpha-beta search + leaf evaluation. |
| `src/logic.rs` | API glue. `get_move` → search with a time budget; old one-move-ahead logic kept as `greedy_move` (fallback, and the arena baseline "greedy"). |
| `src/main.rs` | Rocket server; moves computed on `spawn_blocking`. |
| `examples/arena/` | Local game runner (`main.rs`) and opponent bots (`bots.rs`). |
| `examples/replay.rs` | Replays a real game from the engine API and shows what the search thinks each turn. |
| `examples/bench.rs` | Fixed-position, fixed-depth search benchmark (speed + determinism check). |

### How the search works (current, `d009e65`)
- **Time budget:** game timeout minus `DEFAULT_RESERVE_MS = 350` → 150 ms on a 500 ms
  turn. Override with env `CORNELIUS_RESERVE_MS`. Started at 200 ms reserve; raised
  because live replies hit ~450 ms and timed out occasionally. Still ~1 timeout per
  ~2,000 live moves (one-off host/network spikes).
- **Duels:** paranoid alpha-beta (Cornelius moves, the opponent replies with its worst
  move for Cornelius, both applied simultaneously). Reaches ~9-11 turns in 150 ms
  (~1M positions/s since `d009e65`; was ~300k).
- **Multi-snake:** the nearest `MAX_ACTIVE = 2` opponents (3 if one is within
  `CLOSE = 3`) are searched adversarially (cartesian product of their moves) for
  `ADVERSARIAL_TURNS_MULTI = 2` turns, and opponents **at least as long as
  Cornelius** for `THREAT_TURNS_MULTI = 4` turns (not in royale / on hazard boards).
  Everyone else, and everyone after that horizon, moves by `passive_move` (roomy, away
  from bigger heads, towards food when hungry).
- **Move ordering:** a 64K-entry memory (`Remembered`) of best move and refuting reply
  per position fingerprint; ordering only, never scores. Gave 3-6x fewer nodes.
- **Partial iterations** are used: if time runs out mid-depth, a fully searched move
  that beat the previous best is taken.
- **"Everything loses" fallback:** if every move loses against perfect play, play the
  previous depth's best move unless it loses within 2 turns.
- **Evaluation** (`evaluate`): Voronoi territory (`territory`, ties to the longer snake,
  hazard squares worth 0.25) minus 0.5x opponents' (duel) or 0.2x (multi);
  `KILL = 300` per eliminated opponent; `length_value(lead)` = 40/segment when behind,
  25 when 1-2 ahead, +4 beyond; `TRAPPED = -50,000` if Cornelius's room < length;
  `OPPONENT_TRAPPED = +1,500`; food distance × `appetite` (1.5 / 0.75 / 0.15 by lead,
  higher when low on spare health); `STARVING = -40,000`; health terms; head-to-head
  proximity terms; hazard terms; hazard-aware food cost (`food_cost`) on hazard boards.
- **Royale only** (`wait_for_bodies`): room/territory count squares that empty later
  if the snake has enough room to wait for them.
- **Speed (`d009e65`):** `fill` and `territory` have bit-board twins (`fill_bits`,
  `territory_bits`, `sim::Bits`, one `u128` per set) used on boards ≤128 squares that
  aren't wrapped, royale or constrictor, with ≤8 snakes; otherwise the square-by-square
  originals run. Test `bit_boards_score_exactly_like_square_by_square` checks they
  agree bit-for-bit on 10k+ random positions; **any change to `fill`/`territory`
  must be made in both**. Children are built in reused buffers (`Searcher::child`,
  `pool`; `State`/`Snake` have hand-written `clone_from`), reply lists are on the
  stack (`Replies`). Evaluation is still ~80% of the time, mostly `territory_bits`.
- **Disabled, kept for reference:** `BEST_REPLY` (best-reply search) — see results.

## Commit history (why each exists)

| Commit | Change | Evidence |
|---|---|---|
| `f045ebb` | Replaced one-move-ahead logic with search + sim + arena | vs old logic: duels 93-97% wins, standard ~40% (25% fair), royale 52% |
| `89606db` | Reserve 200→300 ms (owner pushed) | live replies up to 450 ms |
| `fa21ca5` | Reserve 350 ms (150 ms thinking); replay tool | a timeout at 268 ms typical latency; 150 ms still won 97% of duels vs old logic |
| `058aa92` | Opponents ≥ Cornelius's length adversarial for 4 turns (not royale) | snork 4-snake: 3/20 → 8/20 wins; vs previous version 46-31 |
| `8b1362b` | Cosmetics; royale-only "wait for bodies" room counting | royale 23-14 vs previous (calibration 15-18) |
| `d009e65` | 3.3x faster search, identical decisions at fixed depth (bench) | duels **39-21** (seed 41; calibration 26-34) and **52-28** (seed 4242); standard 39-37 (calibration 40-36). Snork not yet checked. |

## Testing method (use this; it works)

### Tools
```bash
cargo test --release --lib                       # 28 tests
cargo run --release --example bench              # positions/s + depth in 300 ms
cargo run --release --example arena -- --mode standard --games 40 --threads 4 \
    --seed 9 --lineup search@100,http://127.0.0.1:8101,greedy,pool
cargo run --release --example replay -- game.json frames.json strixcore 0 400 --brief
```
Arena players: `search[@ms]`, `greedy`, `hybrid`, bots `random hungry bully spacey
tailchaser straight edger`, `pool` (random bot per game from `--pool`), and
`http://host:port` (any snake server; sends full official ruleset settings and
`shout: ""` — snork rejects null/missing fields). `--trace` prints the board when
`search` dies. Keep total threads ≤ half the cores or moves overrun their budget.

### A/B against the deployed version (the reliable comparison)
1. Build the deployed commit's server binary and copy it somewhere outside `target/`.
2. Run it: `PORT=8101 CORNELIUS_RESERVE_MS=400 RUST_LOG=warn ./cornelius-<commit>.exe`
   (400 reserve → 100 ms, matching `search@100`).
3. Build the candidate's arena into its own dir: `CARGO_TARGET_DIR=target/expN cargo
   build --release --example arena` (the running `arena.exe` can't be overwritten on
   Windows).
4. Put both in the same games, same seeds:
   - Standard: `--seed 9`, lineups `search@100,<baseline>,greedy,pool` and
     `search@100,<baseline>,hungry,bully`, 40 games each (80 total).
   - Duels: `--mode duel --seed 41` (60 games) and a fresh seed (e.g. 4242, 80 games).
   - Royale: `--seed 13`, `search@100,<baseline>,greedy,pool`, 40 games.
5. **Compare against a same-code calibration (A/A)**, not 50/50:
   - Standard A/A (deployed vs deployed, seed 9): batch 1 **19-17**, rerun **15-18**;
     batch 2 **21-19**. Totals 40-36 over 80. So a 40-game batch swings ±4 wins.
   - Duel A/A (seed 41, 60 games): **26-34**. Duels are very noisy.
   - Royale A/A (seed 13, 40 games): **15-18**.
   - Only trust multi-batch totals; single batches mislead (one variant looked +6 in
     duels and was -12 on fresh seeds).

### Faster, reproducible A/B: fixed positions instead of time (branch `experiments`)
Branch `experiments` (local, not pushed) adds `CORNELIUS_NODES=<n>`: every search
looks at exactly `n` positions instead of using its time budget (unset = unchanged
behaviour). Results then don't depend on machine load, so run **~7-8 arena threads**
instead of 4 (each game has two searching snakes; keep HTTP replies under 500 ms),
and the same seed replays identically. ~100,000 positions ≈ 100 ms at the new speed;
use 150000 to match live. **Set it for both sides**: the candidate arena and the
baseline server (built from `experiments`, i.e. `d009e65` + this switch):
```bash
PORT=8101 CORNELIUS_NODES=100000 RUST_LOG=warn ./cornelius-d009e65-nodes.exe
CORNELIUS_NODES=100000 <candidate>/arena.exe --mode standard --games 80 --threads 8 \
    --seed 9 --lineup search,http://127.0.0.1:8101,greedy,pool
```
**Validated 2026-12-02:** A/A (`d009e65` vs itself, 100000 positions, 8 threads, seed
9, greedy/pool) split **18-19**, no timeouts, slowest reply 187 ms, **40 games in 3.5
min** (vs ~7 min time-based at 4 threads). A later run had 1 baseline HTTP timeout at 8 threads (slowest ~210 ms), so stay at ≤8 threads and check the timeouts column. It
can't measure speed changes (only decisions).
The branch also has the threat-window env hooks (`CORNELIUS_THREAT_TURNS`,
`CORNELIUS_THREAT_ANY=1`, `CORNELIUS_THREAT_NEAR=<squares>`: opponents whose head is
within that distance of Cornelius's stay adversarial for the threat window whatever
their length). Strip them before shipping a winner as constants.

### Strong external opponents: snork
- Cloned at `F:\MainFolders\Projects\BattleSnakes\opponents\snork`
  (github.com/wrenger/snork, MIT; README claims its Tree agent placed 1st/2nd in
  global/duel/royale arenas, Flood 2nd in Elite Division Winter Classic 2021).
  Owner approved downloading and running it.
- Run: `./target/release/server.exe --host 127.0.0.1:5001 --latency 300 --config
  '{"Tree":{}}'` (Flood on 5002, Mobility on 5003). **`--latency 300` gives 200 ms; at
  ≤150 ms snork silently falls back to a 1-ply search**, so never give it less.
- Reference results for the deployed logic (200 ms each):
  - Duels seed 77, 16 games: vs Tree 13/16, vs Flood 10/16 (another run 8/16).
  - 4-snake vs Tree+Flood+Mobility seed 77, 12 games: 4/12 wins, avg place 2.33;
    seed 303, 8 games: 4/8.
  - The old one-move logic: duels vs Tree 0/16, vs Flood 3/16; 4-snake 0/12.

### Live-game analysis
- Engine API (public, no auth): `https://engine.battlesnake.com/games/<id>` and
  `.../frames?offset=N&limit=100` (page until `Count < 100`; join `Frames` arrays into
  `frames.json` for `replay`). Frame snakes have `Latency`, `Error`, `Death{Cause,Turn}`.
- Profile HTML rows: date, mode, snake count, placement badge, **winner only**; get
  players per game from frame 0.
- Note: replaying with the same code may pick a different move from the live game
  when scores are near-tied (timing differences), so look at score gaps, not just
  the chosen move.

## Results of everything tried (all vs the deployed version, same games)

| Idea | Standard (80 games) | Duels | Royale | Decision |
|---|---|---|---|---|
| Stronger appetite when behind (`1.5+0.7*deficit`, cap 5) — 2026-12-02 night | 32-39 | – | – | rejected |
| Threat horizon 4 turns for longer snakes | 46-31; snork 8/20 vs 3/20 | unchanged | 11-27 | **shipped, not in royale** |
| Room + territory count squares that empty later ("wait for bodies") | 29-47 | 31-28 | **23-14** | **royale only** |
| …room-count half only | 29-47 | – | – | rejected |
| …territory half only | 31-45 | – | – | rejected |
| Best-reply search (Schadd & Winands 2011) instead of paranoid product | 30-41 | n/a | – | code kept, `BEST_REPLY = false` |
| Threat horizon 6 turns | 17-18 (1 batch) | – | – | rejected: snork 1/12 vs 4/12 |
| Predicted opponents avoid pockets smaller than their length | 33-44 | n/a | – | rejected; snork 3/12 vs 4/12; code reverted |
| Late-duel aggression (crowded duel: opponent room weight 1.0, trapped bonus x3) | 30-43 | 33-27 then **34-46** fresh seeds | – | rejected; code reverted |
| Duel: keep valuing lead beyond +2 (+6/segment) and appetite ≥0.4 when ahead | – | snork Flood 8/16 vs 10/16, Tree 13/16 = | – | rejected |
| "Cramped" penalty (room < 2x length) for the self-trap | not tested | – | – | rejected: didn't change the real position at all |
| Faster search (bit boards, no per-node allocation) | 39-37 | **39-21, 52-28** | – | **shipped `d009e65`** |
| Fast search + threat horizon 5 (vs `8b1362b`) | 14-20, 24-15 = **38-35** (fast alone 39-37) | same as fast (only 2+ opponents) | – | no gain; not shipped |
| Fast search + threat horizon 5 for every searched opponent, any length | vs `8b1362b`: 19-19, 23-16 = **42-35**; vs `d009e65` (node-based): 25-12, 18-20 = **43-32** | unchanged | unchanged | **branch `threat-any-5`, ship after snork check** |
| Threat horizon 5 for opponents within 4 squares, any length (vs `d009e65`, node-based) | 18-16, 18-21 = 36-37 | unchanged | – | rejected |
| Opening appetite: in multi-snake standard, appetite ≥3.0 while Cornelius is shorter than 8 (vs `4619d79`, node-based, 3 threads) | 14-24, 17-22 = **31-46** | unchanged | unchanged | rejected; length at turn 50 barely moved (6.9 vs 6.8). Branch `exp-food` |

## What the live games and analysis showed

- Live with the search (2026-12-02): duels ~81-87% wins (e.g. 28/33, 30/37); royale
  strong after the room fix; 4-snake Standard ~50%. Ratings moved Standard 45.4→51-52,
  Duels 12.5→27, Royale 23.6→30.
- **Duel losses are all late (200+ turns), close in length (0-3 segments), on a
  crowded board**: the opponent wins the space battle; 3 of 5 sampled losses were
  self-collisions after running out of room.
- **all day breakfast** (tournament entrant; 1,877 games; Standard 52.6, Duels 39.5)
  beat strixcore 7 of 10 meetings; it searches (~200-415 ms) and **wins duels while
  much shorter** (e.g. 30 vs 53) by space control; eats ~6-8 food/100 turns whatever
  its lead. strixcore eats only 4.9/100 turns when ≥3 ahead (by design: past +2,
  length is worth little).
- 4-snake losses: Cornelius falls behind the strongest snake in length mid-game, then
  gets pinned against a wall/corner by a longer snake.
- Self-trap example (game `20980dcc-3932-40a6-b06e-f1ae76992a08`, vs Winter Trial):
  turns 156-158 scored up -53 vs left -54 (a coin flip); the seal completes ~10 turns
  later, **beyond the 8-9 turn horizon**, so no leaf heuristic tried could see it.
- Unlucky-spawn example: a duel lost because food spawned next to the opponent, it ate,
  and its tail (Cornelius's only escape) stayed put a turn. Possible rule: treat "only
  escape is through an opponent's tail" as risky when the opponent might eat.

### Live 4-snake losses, 2026-12-02 17:52-18:00 UTC (tournament-style lineup)
Six losses in a row vs Winter Trial, Winter CMS, Cosmic Nightmare, dans-battlesnake
and a newcomer "you seem nervous" (won 3 of the 6). Games (prefix): `c7c04a35`,
`aada30bc` (self-trapped at turns 43 / 57, length 7); `6b843d33`, `5bcb30e5`,
`cda2fd2c`, `082558d6` (head-on losses to longer snakes; Cornelius 10 vs 17, etc.).
Replays (`replay ... --brief --budget 150`) show **one root cause**: one turn before
the trap appears, the search rates the position fine at depth 11-15 (`c7c04a35` T37
+24, `6b843d33` T114 +118, `5bcb30e5` T126 -246); the next turn it finds a forced
loss in 4-5. The seal needs opponents to play well for 5+ turns, but they're only
adversarial for 4 turns (2 if shorter than Cornelius); after that `passive_move`
predicts them, and its food-seeking moves away from the trap. In `c7c04a35` the
sealing snake (dans) was *shorter* after Cornelius ate, so it went passive after 2
turns: trapping doesn't need length, only head-to-heads do.
**More depth alone doesn't fix it** (the fast version also rates T37 fine at depth 13).
Replays with a longer window: horizon 5 sees each trap 1 turn earlier, horizon 6 1-2
turns earlier, and both pick different moves at some earlier turns (5-any steers out
of the corner in `c7c04a35` T34/T36). Whether those survive needs the arena.

## Most promising next work

0. **Shipped `4619d79`, then reverted it before the tournament** (5-turn threat window for
   any searched opponent, multi-snake). Arena: 43-32 vs `d009e65` (bots); snork 4-snake on
   the Mac, 200 ms, seeds 77+303: 7/20 wins (avg place 2.45) vs 5/20 (2.60). **Live it won
   3/11 4-snake games (2/7 with Winter CMS) vs 16/30 (5/6 with Winter CMS) for `d009e65`.**
   Replays of 3 losses: both versions see the forced loss on the same turn, positions
   were already ~-200 25 turns earlier; the new one searches 1-3 plies shallower and in
   `f56b5bf5` no longer sees an opponent-trap the old one valued at +1,500. Lesson: bot
   arena wins don't transfer to the real field; check live results against the actual
   opponents (more snork-like opponents needed locally). Retest with a bigger live
   sample, or a narrower rule (e.g. only opponents near Cornelius).

1. **The opponent window in multi-snake** (see above). Horizon 6 was rejected at the
   old speed (it cost too much depth); with 3.3x speed it may now pay. Results of
   horizon 5 / 5-any are in the results table; horizon 6 untested at the new speed.
   Check snork 4-snake for any candidate. The experiment used two uncommitted env
   hooks: `CORNELIUS_THREAT_TURNS` in place of `THREAT_TURNS_MULTI` in
   `Searcher::new`, and `CORNELIUS_THREAT_ANY=1` turning min_node's
   `st.snakes[k].len() >= my_len` test into `threat_any || ...`. Re-add them to try
   more settings; the A/B baseline is now `d009e65`, so rebuild that server first.
   Also try a *proximity* threat rule (opponents near Cornelius's head or region stay
   adversarial whatever their length), since sealing doesn't need length.
2. **Better prediction past the window:** `passive_move` is food-seeking, but strong
   opponents (searching snakes) cut off space. Predict each with a 1-ply version of our
   own evaluation (territory/room); affordable now with the faster search. Probably
   the biggest remaining Standard gain; needs large-sample testing.
3. **Pocket exit penalty:** 2 of 3 live traps were edge/corner pockets with a 1-2
   square exit an opponent was approaching; positions are listed above to test on.
4. Study "you seem nervous" (new, won 3 of 6 tournament-style 4-snake games) by
   replaying its wins, as was done for all day breakfast.
5. **Snork check of `d009e65`** (not done yet): duels vs Tree/Flood and 4-snake.
6. **Seal detection in the evaluation:** score a region as lost when the opponent can
   reach its exit before Cornelius can leave, not just "room < length".
7. Weight tuning (self-play / Bayesian, like snork's `hpo/`) with large samples
   (several hundred games per arm); single 40-game batches are too noisy.

## Session 2026-12-02 evening (Mac)

- Development moved to the owner's Mac (4 performance + 4 efficiency cores, ~2.5 cores of
  background load). snork is at `../opponents/snork` (`target/release/server`, no `.exe`).
  Arena threads: **3** for node-based A/B (6 gave 87 baseline timeouts), **2** with snork.
  Don't compile while a test runs. Build experiments with `CARGO_TARGET_DIR=target/<name>`.
- Local branches: `experiments` (`d009e65` + `CORNELIUS_NODES` + arena length stats at turns
  50/100), `exp-threat5` (+ shipped change; baseline server for node-based A/B),
  `exp-food` (rejected opening appetite, env `CORNELIUS_EARLY_LEN` / `CORNELIUS_EARLY_APPETITE`).
- Live 4-snake losses since `d009e65`: almost all "self-collision" = sealed in a pocket
  with safe squares 2-6 turns earlier, and strixcore usually the shortest snake by turn 50.
  The replay of `81c52a81` shows why: with 1-2 food on the board, every food was tied or
  near-tied with a longer snake, and the territory tie rule gives it to the longer snake.
  More appetite didn't help (above); ideas: model food races separately from head-to-head
  ties, or predict which snake actually goes for each food.
- Winter CMS (tournament entrant) beat strixcore twice after the deploy; `1f53048d` was a
  2-snake endgame (25 vs 26) already lost 12 turns before the head-on (space battle).

## Rules for changes (what the owner expects)

- Test against the **deployed version in the same games** (A/B with the HTTP baseline),
  compare with the A/A calibration, use multiple seeds/lineups, and check snork.
- Ship only if Standard and duels are at least level and something clearly improves.
  Don't overfit to a single opponent (e.g. all day breakfast).
- Keep Standard/duel behaviour byte-identical when changing other modes: compare
  `bench` fixed-depth output (nodes, best move, scores) with the deployed commit.
- Don't run downloaded third-party code without the owner's OK (snork was approved).
