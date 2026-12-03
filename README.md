# 2048

The tile game you already know: slide, merge, reach 2048 — with undo, a best
score that survives the browser, and a saved game that survives the tab.

The whole app is Rust — the slide-and-merge rules, the merge-once-per-pair
rule, the score, the win, the undo history and the saved game. `cargo build`
writes a publishable static site into `dist/`. There is no server and no
account, and nothing leaves your machine.

A member of the family of Rust PWAs built from
[`bot-git-ai/pwa_template`](https://github.com/bot-git-ai/pwa_template); a
first version of the game ran inside a chat as a published artifact, and this
is the whole game rebuilt for its own installable app.

## Build

Two steps, because there are two targets. Nothing generated is committed.

```bash
rustup target add wasm32-unknown-unknown
# the generator must be the version Cargo.lock records
cargo install wasm-bindgen-cli --locked \
  --version "$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)"

# 1. the app: compile to wasm and generate the bindings
cargo build --locked --lib --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir dist --out-name app \
  target/wasm32-unknown-unknown/release/game2048.wasm

# 2. the rest of the site
touch build.rs
cargo build --release --locked
```

That gives you a publishable `dist/`. **The order matters**: step 2 derives the
service worker's cache name from the wasm, so running it first would pin that
to the previous build. The `touch` matters too — `build.rs` writes into the
source tree, not `OUT_DIR`, so cargo will not re-run it for a second identical
invocation.

`cargo test --locked` needs none of the above: it runs without the wasm target
or the bindings generator.

## Use it

Swipe or press an arrow key (WASD and HJKL work too): every tile slides as far
as it can, and equal neighbours merge into their sum — each pair once per move,
so 2 2 2 2 becomes 4 4, never 16. Every move spawns one tile, a 2 nine times
out of ten. Reaching 2048 wins the game and offers to let you keep going; a
full board with no equal neighbours is over.

**Undo** takes back one move — board, score and win flag together, up to
sixteen moves deep. The game saves itself after every move, and the best score
is remembered across games; a fresh board that nobody played leaves nothing in
the browser at all.

**The board is the app.** It takes the whole screen: the title and the two
scores sit above it, the controls below. The keyboard works without clicking
the board first, and swipes work on a phone.

## Verification

```bash
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --lib --target wasm32-unknown-unknown -- -D warnings
```

The rules are unit tested natively — every direction's compaction, the
merge-once rule, the no-op move, the win, undo (including the restore of the
exact pre-move state), and every way a saved game can be corrupt. `tests/shell.rs`
is the executable specification of the build's shape. Both clippy passes are
required; a clean host build says nothing about the wasm one.

## Licence

AGPL-3.0-only. See `LICENSE`.
