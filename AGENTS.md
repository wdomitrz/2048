# game2048

2048 as a Rust PWA, built from `pwa_template` — a member of the family of
small static PWAs this host serves beside `minesweeper` and the rest. The
template's contract lives in `INSTRUCTIONS.md`, kept as-is; this file records
the decisions taken on top of it. AGPL-3.0-only, see `LICENSE`.

This is a standalone private repository. The GitHub remote the fork/upstream
mechanics expect is wired: `origin` = `bot-git-ai/game2048` (private fork),
`upstream` = `wdomitrz/2048` (the user's public repo, LICENSE-only — the app
predates it, so the histories were connected by a content-empty merge of
upstream's root, not by forking). Nothing pushes to `upstream`; releases
publish to `origin/master` only, and a fork→upstream PR (`bot-git-ai:master`
→ `wdomitrz:master`) is possible whenever wanted — merge, never squash, or
the lineage merge would re-show on every later PR.

## Where the rules live

- `src/game2048.rs` — the game: the board as 16 numbers, the slide-and-merge
  rules, the score, the win, the undo history, the storage format and every
  word the page says about the state. No `web-sys`, `js-sys` or
  `wasm-bindgen`, so plain `cargo test` runs the whole rule set natively.
- `src/ui.rs` — the browser layer: the spawn RNG (`Math.random`, the one
  place randomness is needed), the keyboard and swipe input, the board paint,
  storage, and the offline machinery carried unchanged from the template.
- `src/ui.html`, `src/style.css` — the shell and the one stylesheet.
- `build.rs`, `assets/icon.svg`, `src/service-worker.js` — the site generator
  and its inputs, as the template describes them.

## Decisions on top of the template

- **Undo is domain state, not UI state.** The history lives in `Game`
  (`UNDO_DEPTH` = 16), because undo is a rule of the game and the bug this
  game's chat-side prototype shipped — a snapshot taken mid-move, restored as
  corruption — is exactly the kind of bug only a unit test catches. The
  snapshot is taken before any mutation, after the move is known to be real.
- **Game equality ignores history.** `PartialEq` compares board, score and
  win flag: a restored game has no history, and that is not a difference a
  player could see. This is what makes `from_stored` round-trip tests honest.
- **The board is sixteen fixed cells rebuilt as one HTML string.** No
  per-tile element identity exists to drift. The prototype behind this app
  was rewritten three times chasing DOM/state desync before this lesson
  landed; here the board on screen is a pure function of `Game::board` and
  animations are classes (`pop`, `spawn`) that the next paint replaces.
- **No slide animation.** Tiles do not visually travel; a move reads as a
  full repaint with pops on merged cells. The travelling-tile version is what
  desynced three times in the prototype; if it ever comes back, it comes back
  behind the fixed-slot renderer, not instead of it.
- **`prefers-reduced-motion` turns the pops off**, per the template's media
  query rule; the game is fully playable as pure repaints.
- **Light scheme recolours only the low tiles** (2–16). The dark tile scale's
  low end carries light text; on a light background those become light tiles
  with dark text, while 32 and up stay saturated with light text in both
  schemes. The one icon colour stays `#444444`, the family's.
- **The icon is the 2×2 grid with one filled, arrow-marked tile.** A numeral
  would need a font the build does not have and must not fetch; the grid says
  "tile game" and the filled tile says "merge". Its digest is pinned in
  `tests/shell.rs` and in both workflows, as the template requires.
- **`STATUS` wording lives in one `words()` function** in `ui.rs`, per the
  template's one-owner rule; the win line is the one composed string because
  it carries the score.
- **Storage is `v1|cells|score|won`** under `game2048.state.v1`, with `best`
  under its own key `game2048.best.v1` (it is a fact about the player, not
  the board, so it outlives every New game — the same reasoning as
  minesweeper's flag-mode key). An untouched board stores nothing. A restored
  game starts with an empty undo history: undo across a reload is not a
  promise this app makes.

## Verification

```
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --lib --target wasm32-unknown-unknown -- -D warnings
```

Both clippy passes are required. The two-step build, in order, produces
`dist/` — see the template's `AGENTS.md` for why the order and the `touch`
are not optional. Nothing generated is committed; `tests/shell.rs` enforces
that.
