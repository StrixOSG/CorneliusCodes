# I would like to introduce you to my [Battlesnake](http://play.battlesnake.com?utm_source=github&utm_medium=readme&utm_campaign=go_starter&utm_content=homepage) friend, Cornelius

![a corn snake](https://user-images.githubusercontent.com/8124558/132770698-160c6a6a-5b30-4b7d-9448-8982010b2027.jpg)

Cornelius is built with Rust, and they are a wiggly darling.


## Really Serious Snake Etiquette

Remember to always treat Cornelius like a proper little snake. Don't refer to their brain as "code"; respect their snakeness. Cornelius uses "They"/"Them" pronouns.

For example, rather than saying "We need to fix the bug where they don't go to `0, 0`", you should say "The poor little love, Cornelius, is afraid of `0, 0` on the board and could do with some help getting there".

## Technologies Used

* [Rust](https://www.rust-lang.org/)
* [Rocket](https://rocket.rs)
* [Docker](https://www.docker.com")

## How Cornelius thinks

Each turn Cornelius imagines the next several turns ([src/search.rs](src/search.rs)),
using a copy of the game rules ([src/sim.rs](src/sim.rs)). They assume the nearest
one or two opponents will answer with whatever is worst for Cornelius, and search one
turn deeper at a time until their time is up. Positions at the end of each imagined
line are scored on territory (squares Cornelius reaches before anyone else), length
compared with the longest opponent, room to live, food and hazards.

Safety always comes first: a move that loses against the opponents' best replies
scores below any move that doesn't, however much food or territory it wins. Length
only tips the balance between safe moves. Behind or level, Cornelius values food
highly; more than two segments ahead, they mostly stop eating and play for space.

Cornelius thinks for the game's timeout minus 350 ms (150 ms of a 500 ms turn),
leaving room for the network and a busy server. Set `CORNELIUS_RESERVE_MS` to keep
back more or less; if the dashboard shows timeouts, keep back more.

## Running Tests

Cornelius's test suite can be run with `cargo test`.

## Local arena

`examples/arena/` plays full games on your machine and reports each player's win
rate, placement and how it was eliminated. Use it to check that a change helps
before it goes live:

```bash
cargo run --release --example arena -- --mode duel --games 200
cargo run --release --example arena -- --mode standard --lineup search,greedy,greedy,greedy
cargo run --release --example arena -- --mode standard --lineup search,pool,pool,pool
cargo run --release --example arena -- --mode royale --budget 100 --threads 8
```

Players:

* `search`: the look-ahead Cornelius the server runs.
* `greedy`: the earlier one-move-ahead Cornelius.
* `random`, `hungry`, `bully`, `spacey`, `tailchaser`, `straight`, `edger`: opponents
  with their own styles (see `examples/arena/bots.rs`).
* `pool`: a different opponent each game, drawn from `--pool` (all of the above by default).
* `http://localhost:8000`: any Battlesnake server, called the way the real engine calls it.
  Run someone else's snake locally and point the arena at it.

`--budget` is how long `search` thinks per move (default 60 ms, shorter than a real
game so batches finish quickly); `search@150` gives one player its own budget.
Keep `--threads` at or below half your CPU cores, or moves run over their budget.
`--trace` prints the board each time `search` is eliminated.

## Replaying a real game

`examples/replay.rs` loads a game from the Battlesnake engine's public API and shows,
turn by turn, the board, the move a snake made and what Cornelius's search thinks of
that position now. Use it to find where a lost game went wrong (download steps are at
the top of the file):

```bash
cargo run --release --example replay -- game.json frames.json strixcore 0 425 --brief
cargo run --release --example replay -- game.json frames.json strixcore 140 150
```

## Benchmark

`cargo run --release --example bench` searches fixed positions to a fixed depth and
reports positions per second, then how deep each gets in a 300 ms turn. When making
the search faster, the chosen moves and best scores must stay the same.

## Running in container

You can run Battlesnake in container with Docker:

```bash
docker build --build-arg PORT=3000 -t cornelius-codes .
docker run --name cornelius-codes -d -p 3000:3000 cornelius-codes
```
The port build argument is optional and will default to 8080. Remember
to expose it to host in `docker run` command

## Playing Battlesnake

### Completing Challenges

If you're looking for the Single Player Mode of Battlesnake, or something to practice with between events, check out [Challenges.](https://docs.battlesnake.com/guides/quick-start-challenges-guide)

### Joining a Battlesnake Arena

Once you've made your Battlesnake behave and survive on its own, you can enter it into the [Global Battlesnake Arena](https://play.battlesnake.com/arena/global) to see how it performs against other Battlesnakes worldwide.

Arenas will regularly create new games and rank Battlesnakes based on their results. They're a good way to get regular feedback on how well your Battlesnake is performing, and a fun way to track your progress as you develop your algorithm.

### Joining a Battlesnake League

Want to get out there to compete and win prizes? Check out the [Quick Start League Guide](https://docs.battlesnake.com/guides/quick-start-league-guide) for information on the how and when of our competitive seasons.

---

## Resources

All documentation is available at [docs.battlesnake.com](https://docs.battlesnake.com), including detailed Guides, API References, and Tips.

You can also join the Battlesnake Developer Community on [Discord](https://play.battlesnake.com/discord?utm_source=github&utm_medium=readme&utm_campaign=go_starter&utm_content=discord). We have a growing community of Battlesnake developers of all skill levels wanting to help everyone succeed and have fun with Battlesnake :)

Check out live Battlesnake events on [Twitch](https://www.twitch.tv/battlesnakeofficial) and see what is happening when on the [Calendar.](https://play.battlesnake.com/calendar?utm_source=github&utm_medium=readme&utm_campaign=go_starter&utm_content=calendar)

Want to contribute to Battlesnake? We have a number of open-source codebases and would love for you to get involved! Check out our page on [Contributing.](https://docs.battlesnake.com/guides/contributing)
