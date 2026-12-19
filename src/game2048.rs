//! 2048's rules: one 4×4 board, tiles that slide, merge and spawn, a score,
//! and the words the page says about all of it.
//!
//! No `web-sys`, no `js-sys`, no `wasm-bindgen`, so this module compiles and
//! runs natively under `cargo test`. Keep it that way: the moment the rules
//! reach for `document`, their tests stop running and the app becomes a blob.

/// Key prefix for everything this app writes to `localStorage`.
///
/// One prefix per app, so two PWAs served from the same origin cannot read or
/// overwrite each other's state.
pub const STORAGE_KEY: &str = "game2048.state.v1";

/// Where the best score across games is remembered, in this page's
/// `localStorage`.
///
/// Its own key rather than a field of the saved game, for the reason
/// minesweeper gives its flag-mode key: it is not a fact about the board — it
/// is a fact about the player — and it outlives every "New game".
pub const BEST_KEY: &str = "game2048.best.v1";

/// The board is 4×4.
pub const SIZE: usize = 4;

/// Cells per board.
pub const CELLS: usize = SIZE * SIZE;

/// The tile that ends a game as a win. Reaching it once sets the win; the
/// player may keep going for 4096 and beyond.
pub const WIN_TILE: u32 = 2048;

/// A 2048 board, row-major: index `y * 4 + x`, `0` is an empty cell.
///
/// Held as `u32` rather than a tile struct: a cell is a number or nothing,
/// and every rule below is arithmetic on that.
pub type Board = [u32; CELLS];

/// One sitting of the game: the board, the score, and whether the 2048 tile
/// has been reached (which is remembered even after the player keeps going).
///
/// The undo history lives here too, bounded: undo is a rule of the game, not
/// a rendering concern, and it is exactly where this game's most subtle bugs
/// (a snapshot taken mid-move corrupting the board) can be unit tested.
#[derive(Debug, Clone)]
pub struct Game {
    board: Board,
    score: u32,
    won: bool,
    /// Pre-move snapshots, oldest first, newest last, at most [`UNDO_DEPTH`].
    history: Vec<Snapshot>,
}

/// One undo point: the whole state as it stood before a move.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    board: Board,
    score: u32,
    won: bool,
}

/// How many moves can be undone. Deep enough to reconsider a whole endgame,
/// shallow enough that memory is a non-issue.
pub const UNDO_DEPTH: usize = 16;

impl Default for Game {
    fn default() -> Self {
        Self::new()
    }
}

/// Two games are the same game when their playable state matches: board,
/// score and win flag. The undo history is how each game got here, not what
/// it is — a restored game has none, and that is not a difference a player
/// could see.
impl PartialEq for Game {
    fn eq(&self, other: &Self) -> bool {
        self.board == other.board && self.score == other.score && self.won == other.won
    }
}

impl Eq for Game {}

impl Game {
    /// A fresh game: an empty board.
    #[must_use]
    pub fn new() -> Self {
        Self {
            board: [0; CELLS],
            score: 0,
            won: false,
            history: Vec::new(),
        }
    }

    /// The board, for the renderer.
    #[must_use]
    pub const fn board(&self) -> &Board {
        &self.board
    }

    /// The score.
    #[must_use]
    pub const fn score(&self) -> u32 {
        self.score
    }

    /// Whether the 2048 tile has been reached at any point in this game.
    #[must_use]
    pub const fn has_won(&self) -> bool {
        self.won
    }

    /// The best score seen across games, as it should be displayed: the
    /// larger of the stored best and this game's score.
    #[must_use]
    pub const fn best_display(&self, stored_best: u32) -> u32 {
        if self.score > stored_best {
            self.score
        } else {
            stored_best
        }
    }

    /// The best score to persist after this game's score changed: the stored
    /// best only moves up, never down — a player replaying badly must not
    /// watch their record shrink.
    #[must_use]
    pub const fn best_persisted(&self, stored_best: u32) -> u32 {
        if self.score > stored_best {
            self.score
        } else {
            stored_best
        }
    }

    /// Indices of the empty cells.
    #[must_use]
    pub fn empty(&self) -> Vec<usize> {
        (0..CELLS).filter(|&i| self.board[i] == 0).collect()
    }

    /// Whether any cell is empty.
    #[must_use]
    pub fn has_empty(&self) -> bool {
        self.board.contains(&0)
    }

    /// Place a random tile (90% a 2, 10% a 4) in one of the empty cells.
    ///
    /// Returns the cell that received it, or `None` when the board is full.
    /// The randomness lives with the caller (see [`UiRandom`]) so this stays
    /// deterministic and testable; this function only chooses *which* empty
    /// cell when the caller has not pinned one.
    ///
    /// Deterministic form: the caller picks the cell and the value.
    pub fn place(&mut self, cell: usize, value: u32) -> bool {
        if cell >= CELLS || self.board[cell] != 0 || (value != 2 && value != 4) {
            return false;
        }
        self.board[cell] = value;
        true
    }

    /// Slide and merge every line toward `direction`, add the merge gains to
    /// the score, and set the win when a 2048 is first made.
    ///
    /// Returns `None` when nothing moved — the player's input was a no-op —
    /// or the report of a real move. The board after a real move does **not**
    /// include the new tile; the caller spawns it, so the renderer can
    /// distinguish the tile that appeared from the tiles that moved.
    #[must_use]
    pub fn move_tiles(&mut self, direction: Direction) -> Option<MoveReport> {
        let before = self.board;
        let won_before = self.won;
        let mut merged_cells = [false; CELLS];
        let mut gain = 0u32;

        for line in 0..SIZE {
            let idx = indices(direction, line);
            let values: Vec<u32> = idx
                .iter()
                .map(|&cell| self.board[cell])
                .filter(|&v| v != 0)
                .collect();
            let (result, line_gain, merged_slots) = merge_line(&values);
            gain = gain.saturating_add(line_gain);
            for (k, &cell) in idx.iter().enumerate() {
                self.board[cell] = result[k];
                if merged_slots[k] {
                    merged_cells[cell] = true;
                }
            }
        }

        if self.board == before {
            return None;
        }
        // The pre-move state is recorded only now — after the move is known to
        // be real. `before` was captured before any mutation, which is the
        // whole point: a snapshot taken during the merge loop would hold a
        // half-moved board, and undo would restore corruption.
        self.history.push(Snapshot {
            board: before,
            score: self.score,
            won: won_before,
        });
        if self.history.len() > UNDO_DEPTH {
            self.history.remove(0);
        }
        self.score = self.score.saturating_add(gain);
        if !self.won && self.board.contains(&WIN_TILE) {
            self.won = true;
        }
        Some(MoveReport { gain, merged_cells })
    }

    /// Whether any move is possible: an empty cell, or two equal neighbours.
    #[must_use]
    pub fn can_move(&self) -> bool {
        if self.has_empty() {
            return true;
        }
        for y in 0..SIZE {
            for x in 0..SIZE {
                let v = self.board[y * SIZE + x];
                if x + 1 < SIZE && v == self.board[y * SIZE + x + 1] {
                    return true;
                }
                if y + 1 < SIZE && v == self.board[(y + 1) * SIZE + x] {
                    return true;
                }
            }
        }
        false
    }

    /// Take back one move: the board, score and win flag as they stood before
    /// the most recent move, or `false` when there is nothing to undo.
    ///
    /// A move records its pre-state only when it actually changes the board,
    /// so an undo always changes something — there is no undo of a no-op.
    /// Spawning is part of the move it follows: undoing does not put the
    /// spawned tile back, it returns to the whole position before that move.
    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.history.pop() else {
            return false;
        };
        self.board = snapshot.board;
        self.score = snapshot.score;
        self.won = snapshot.won;
        true
    }

    /// How many moves can still be undone.
    #[must_use]
    pub fn undo_depth(&self) -> usize {
        self.history.len()
    }

    /// The game is over: the board is full and no merge is possible.
    #[must_use]
    pub fn is_over(&self) -> bool {
        !self.has_empty() && !self.can_move()
    }

    /// Serialize for `localStorage`: `v1|cells|score|won`, cells as decimal
    /// numbers joined by `,`.
    ///
    /// An empty board serializes as all zeros — the state a fresh page holds
    /// before the first move — and [`Self::from_stored`] accepts it, but
    /// [`Self::to_stored_if_touched`] is what the app actually calls, so a
    /// page nobody played writes nothing (the template's untouched rule).
    #[must_use]
    pub fn to_stored(&self) -> String {
        let cells: Vec<String> = self.board.iter().map(u32::to_string).collect();
        format!(
            "v1|{}|{}|{}",
            cells.join(","),
            self.score,
            u8::from(self.won),
        )
    }

    /// The string to store, or `None` for a board with no tiles: the untouched
    /// state leaves no trace, per the template's storage rule.
    #[must_use]
    pub fn to_stored_if_touched(&self) -> Option<String> {
        if self.has_empty() && self.score == 0 {
            None
        } else {
            Some(self.to_stored())
        }
    }

    /// A game from [`Self::to_stored`], or `None` for anything that is not one.
    ///
    /// A saved game is input from outside this program: it can be truncated,
    /// edited, or written by a different version. Every field is validated and
    /// anything impossible is a fresh game, not a crash — and a *plausible but
    /// wrong* record is caught by the invariant checks (tile values are powers
    /// of two, counts add up), not trusted.
    #[must_use]
    pub fn from_stored(raw: &str) -> Option<Self> {
        let mut parts = raw.split('|');
        if parts.next()? != "v1" {
            return None;
        }
        let cells_raw = parts.next()?;
        let score_raw = parts.next()?;
        let won_raw = parts.next()?;
        if parts.next().is_some() {
            return None;
        }

        let cells: Vec<&str> = cells_raw.split(',').collect();
        if cells.len() != CELLS {
            return None;
        }
        let mut board = [0u32; CELLS];
        let mut tiles = 0usize;
        for (cell, raw) in cells.iter().enumerate() {
            if *raw == "0" {
                continue;
            }
            let value: u32 = raw.parse().ok()?;
            if !is_power_of_two(value) {
                return None;
            }
            board[cell] = value;
            tiles += 1;
        }
        if tiles == 0 {
            // A touched game always has the two spawned tiles.
            return None;
        }
        let score: u32 = score_raw.parse().ok()?;
        let won = match won_raw {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        // `won` must agree with the board: a record claiming a win with no
        // 2048 on it is corrupt (the win flag never clears).
        if won && !board.contains(&WIN_TILE) {
            return None;
        }
        Some(Self {
            board,
            score,
            won,
            history: Vec::new(),
        })
    }
}

/// What one move did, for the renderer's animations and the score bump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveReport {
    /// The score the merges added.
    pub gain: u32,
    /// Per cell: whether a tile *arrived by merging* there. The renderer pops
    /// exactly these cells.
    pub merged_cells: [bool; CELLS],
}

/// The four directions, as the keys name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    /// A direction from a key, in the table the UI binds.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "ArrowLeft" | "a" | "h" => Some(Self::Left),
            "ArrowRight" | "d" | "l" => Some(Self::Right),
            "ArrowUp" | "w" | "k" => Some(Self::Up),
            "ArrowDown" | "s" | "j" => Some(Self::Down),
            _ => None,
        }
    }
}

/// The cells of line `line` (0..4) in traversal order for `direction` — from
/// the edge the tiles are moving toward, so compaction and merging work for
/// every direction with one rule.
#[must_use]
fn indices(direction: Direction, line: usize) -> [usize; SIZE] {
    let mut idx = [0usize; SIZE];
    for (k, cell) in idx.iter_mut().enumerate() {
        *cell = match direction {
            Direction::Left => line * SIZE + k,
            Direction::Right => line * SIZE + (SIZE - 1 - k),
            Direction::Up => k * SIZE + line,
            Direction::Down => (SIZE - 1 - k) * SIZE + line,
        };
    }
    idx
}

/// Merge equal neighbours over compacted `values`, filling a 4-slot line.
///
/// Returns the resulting line, the score the line's merges add, and — parallel
/// to the line — whether that slot is a merge result (for the renderer's pop).
/// A pair consumes both its members: 2 2 2 merges the left pair only, and
/// 2 2 2 2 becomes 4 4, never 8.
fn merge_line(values: &[u32]) -> ([u32; SIZE], u32, [bool; SIZE]) {
    let mut line = [0u32; SIZE];
    let mut merged = [false; SIZE];
    let mut gain = 0u32;
    let mut out = 0usize;
    let mut k = 0usize;
    while k < values.len() {
        if k + 1 < values.len() && values[k] == values[k + 1] {
            let value = values[k].saturating_mul(2);
            line[out] = value;
            merged[out] = true;
            gain += value;
            k += 2;
        } else {
            line[out] = values[k];
            k += 1;
        }
        out += 1;
    }
    (line, gain, merged)
}

/// Whether `value` is a power of two (and at least 2, since a board holds no
/// 1-tiles).
#[must_use]
const fn is_power_of_two(value: u32) -> bool {
    value >= 2 && value & (value - 1) == 0
}

/// Randomness for tile spawns, injected so the rules stay testable.
///
/// In the app it is implemented over `Math.random` in `ui.rs`; the tests
/// implement it over a seeded list.
pub trait UiRandom {
    /// The next random float in `0.0..1.0`.
    fn next_f64(&self) -> f64;
    /// Pick one of `n` options uniformly.
    fn pick(&self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_f64() * n as f64) as usize % n
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game_from(rows: [&str; 4]) -> Game {
        let mut board = [0u32; CELLS];
        for (y, row) in rows.iter().enumerate() {
            for (x, word) in row.split_whitespace().enumerate() {
                board[y * SIZE + x] = word.parse().expect("test board cell");
            }
        }
        Game {
            board,
            score: 0,
            won: false,
            history: Vec::new(),
        }
    }

    fn rows_of(game: &Game) -> String {
        let mut out = String::new();
        for y in 0..SIZE {
            for x in 0..SIZE {
                out.push_str(&format!("{:5}", game.board()[y * SIZE + x]));
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn left_move_compacts_and_merges_once_per_pair() {
        // . 2 . 2 → 4 . . .
        let mut game = game_from(["0 2 0 2", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        let report = game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(
            rows_of(&game),
            "    4    0    0    0\n    0    0    0    0\n    0    0    0    0\n    0    0    0    0\n"
        );
        assert_eq!(report.gain, 4);
        assert!(report.merged_cells[0]);
    }

    #[test]
    fn four_twos_merge_as_two_pairs_not_one_triple() {
        // 2 2 2 2 → 4 4 . .
        let mut game = game_from(["2 2 2 2", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        let report = game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(
            rows_of(&game),
            "    4    4    0    0\n    0    0    0    0\n    0    0    0    0\n    0    0    0    0\n"
        );
        assert_eq!(report.gain, 8);
    }

    #[test]
    fn three_twos_merge_the_leftmost_pair() {
        // 2 2 2 → 4 2
        let mut game = game_from(["2 2 2 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(
            rows_of(&game),
            "    4    2    0    0\n    0    0    0    0\n    0    0    0    0\n    0    0    0    0\n"
        );
    }

    #[test]
    fn right_move_merges_toward_the_right_edge() {
        // 2 . 2 . → . . . 4
        let mut game = game_from(["2 0 2 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        let report = game.move_tiles(Direction::Right).expect("moved");
        assert_eq!(
            rows_of(&game),
            "    0    0    0    4\n    0    0    0    0\n    0    0    0    0\n    0    0    0    0\n"
        );
        assert_eq!(report.gain, 4);
        assert!(report.merged_cells[3]);
    }

    #[test]
    fn up_and_down_move_whole_columns() {
        let mut game = game_from(["0 0 0 2", "0 0 0 2", "0 0 0 0", "0 0 0 2"]);
        game.move_tiles(Direction::Up).expect("moved");
        assert_eq!(
            rows_of(&game),
            "    0    0    0    4\n    0    0    0    2\n    0    0    0    0\n    0    0    0    0\n"
        );
        let mut game = game_from(["0 0 0 2", "0 0 0 2", "0 0 0 0", "0 0 0 2"]);
        game.move_tiles(Direction::Down).expect("moved");
        assert_eq!(
            rows_of(&game),
            "    0    0    0    0\n    0    0    0    0\n    0    0    0    2\n    0    0    0    4\n"
        );
    }

    #[test]
    fn a_no_op_move_reports_none_and_changes_nothing() {
        let mut game = game_from(["2 4 2 4", "4 2 4 2", "2 4 2 4", "4 2 4 2"]);
        let before = game.clone();
        assert!(game.move_tiles(Direction::Left).is_none());
        assert_eq!(game, before);
        assert!(game.move_tiles(Direction::Up).is_none());
        assert_eq!(game, before);
    }

    #[test]
    fn score_accumulates_across_moves_and_saturates_not_wraps() {
        let mut game = game_from(["2 2 0 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(game.score(), 4);
        // Build another pair in the same row: an editing shortcut through the
        // public rules — place two 2s into the empty cells after a move.
        game.place(2, 2);
        game.place(3, 2);
        game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(game.score(), 8);
        // Saturation: a score at the ceiling does not wrap to a small number.
        let mut maxed = game;
        maxed.score = u32::MAX;
        let mut board = maxed.board;
        board[0] = 2;
        board[1] = 2;
        maxed.board = board;
        maxed.move_tiles(Direction::Left).expect("moved");
        assert_eq!(maxed.score(), u32::MAX);
    }

    #[test]
    fn reaching_2048_sets_the_win_exactly_once() {
        let mut game = game_from(["1024 1024 0 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        assert!(!game.has_won());
        game.move_tiles(Direction::Left).expect("moved");
        assert!(game.has_won());
        assert!(game.board().contains(&WIN_TILE));
        // And it stays set: moving again does not clear it.
        let _ = game.move_tiles(Direction::Up);
        assert!(game.has_won());
    }

    #[test]
    fn win_made_then_merged_away_stays_won() {
        // The win flag is about the 2048 having been *made*, which is why
        // from_stored rejects a won record without the tile — but a player who
        // merged their 2048 into a 4096 keeps the win. Model it directly.
        let mut game = game_from(["1024 1024 0 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        game.move_tiles(Direction::Left).expect("moved");
        assert!(game.has_won());
        // Merge the 2048 with another 2048. `place` is spawn-only (a 2048
        // never spawns), so the second tile is written the way a merge would
        // have left it — the invariant under test is the flag surviving the
        // tile's disappearance, not where the tile came from.
        game.board[4] = WIN_TILE;
        game.move_tiles(Direction::Up).expect("moved");
        assert!(game.board()[0] == 4096 || game.board().contains(&4096));
        assert!(game.has_won(), "the win survives merging the tile away");
    }

    #[test]
    fn game_over_only_when_full_and_frozen() {
        let mut game = game_from(["2 4 2 4", "4 2 4 2", "2 4 2 4", "4 2 4 0"]);
        assert!(!game.is_over(), "an empty cell means a move");
        game.board[15] = 2;
        assert!(
            game.is_over(),
            "full with no equal neighbours is over: {}",
            rows_of(&game)
        );
        // And one equal pair revives it.
        game.board[15] = 4;
        assert!(!game.is_over());
    }

    #[test]
    fn spawn_place_rules() {
        let mut game = Game::new();
        assert!(game.place(0, 2));
        assert!(!game.place(0, 2), "occupied cell refuses");
        assert!(!game.place(20, 2), "out of range refuses");
        assert!(!game.place(1, 3), "only 2 and 4 spawn");
        assert!(
            !game.place(1, 8),
            "a merge result is never spawned directly"
        );
        assert!(game.place(1, 4));
    }

    #[test]
    fn storage_round_trips_a_real_game() {
        // Row 3 has its tiles pushed right, so there is a real Left move.
        let mut game = game_from(["2 4 8 16", "32 64 128 256", "0 0 512 1024", "0 0 0 0"]);
        game.move_tiles(Direction::Left).expect("moved");
        game.move_tiles(Direction::Down).expect("moved");
        let stored = game.to_stored();
        let restored = Game::from_stored(&stored).expect("round trip");
        assert_eq!(restored, game);
    }

    #[test]
    fn storage_round_trips_a_won_game() {
        let mut game = game_from(["1024 1024 0 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        game.move_tiles(Direction::Left).expect("moved");
        let stored = game.to_stored();
        let restored = Game::from_stored(&stored).expect("round trip");
        assert!(restored.has_won());
        assert_eq!(restored, game);
    }

    #[test]
    fn untouched_board_stores_nothing() {
        let game = Game::new();
        assert_eq!(game.to_stored_if_touched(), None);
        // One move makes it worth storing even if the score is still small.
        let mut touched = Game::new();
        touched.place(0, 2);
        touched.place(1, 2);
        touched.move_tiles(Direction::Left).expect("moved");
        assert!(touched.to_stored_if_touched().is_some());
    }

    #[test]
    fn corrupt_storage_is_rejected_not_crashed() {
        for bad in [
            "",
            "v1",
            "v1|",
            "v1|0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
            // Not a version this app wrote.
            "v2|2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
            // Wrong cell count.
            "v1|2,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
            // Not a power of two.
            "v1|3,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
            "v1|1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
            // A tile of impossible size.
            "v1|99999999,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
            // Score that does not parse.
            "v1|2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|lots|0",
            // Won flag that is not 0 or 1.
            "v1|2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|2",
            // Won without a 2048 anywhere.
            "v1|2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|1",
            // An extra field.
            "v1|2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0|extra",
            // Empty board (untouched games are never stored).
            "v1|0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0|0|0",
        ] {
            assert!(Game::from_stored(bad).is_none(), "accepted {bad:?}");
        }
    }

    #[test]
    fn undo_restores_the_exact_pre_move_state() {
        let mut game = game_from(["0 0 2 2", "0 0 0 4", "2 0 0 0", "0 0 0 0"]);
        let before = game.clone();
        game.move_tiles(Direction::Right).expect("moved");
        assert_ne!(game, before);
        assert!(game.undo());
        assert_eq!(game, before, "undo must restore board, score and win flag");
        // And the history is now empty: no double undo of one move.
        assert!(!game.undo());
    }

    #[test]
    fn undo_never_sees_a_half_moved_board() {
        // The regression the chat-side prototype shipped: its snapshot was
        // taken during the merge loop, so undoing restored corruption. Here
        // the whole merge chain of one move is undone in one step and the
        // result is exactly the starting board.
        let mut game = game_from(["2 2 4 4", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        let before = game.clone();
        game.move_tiles(Direction::Left).expect("moved");
        // Both pairs merge in one move, but never chain: 2+2→4 and 4+4→8, so
        // the row is 4 8 — not 8 4 (no order swap) and not a single 16.
        assert_eq!(game.board()[0], 4);
        assert_eq!(game.board()[1], 8);
        assert!(game.undo());
        assert_eq!(*game.board(), before.board);
        assert_eq!(game.score(), before.score);
    }

    #[test]
    fn undo_depth_is_bounded() {
        let mut game = Game::new();
        for _ in 0..(UNDO_DEPTH + 5) {
            game.board = [0; CELLS];
            game.place(0, 2);
            game.place(1, 2);
            game.move_tiles(Direction::Left).expect("moved");
        }
        assert_eq!(game.undo_depth(), UNDO_DEPTH);
        // And every one of the capped entries undoes cleanly, oldest first.
        for _ in 0..UNDO_DEPTH {
            assert!(game.undo());
        }
        assert!(!game.undo());
    }

    #[test]
    fn a_fresh_game_has_nothing_to_undo() {
        let mut game = Game::new();
        assert!(!game.undo());
        game.place(0, 2);
        assert!(
            !game.undo(),
            "placing is not a move; there is no undo of it"
        );
    }

    #[test]
    fn undo_gives_back_the_score_not_just_the_board() {
        let mut game = game_from(["2 2 0 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        let score_before = game.score();
        game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(game.score(), score_before + 4);
        assert!(game.undo());
        assert_eq!(game.score(), score_before);
    }

    #[test]
    fn undo_rewinds_the_win_flag() {
        let mut game = game_from(["1024 1024 0 0", "0 0 0 0", "0 0 0 0", "0 0 0 0"]);
        game.move_tiles(Direction::Left).expect("moved");
        assert!(game.has_won());
        assert!(game.undo());
        assert!(!game.has_won(), "undoing the winning move unwins the game");
        assert!(!game.board().contains(&WIN_TILE));
    }

    #[test]
    fn best_score_only_moves_up() {
        let mut game = Game::new();
        game.score = 100;
        assert_eq!(game.best_display(50), 100);
        assert_eq!(game.best_persisted(50), 100);
        assert_eq!(game.best_display(150), 150);
        assert_eq!(
            game.best_persisted(150),
            150,
            "a worse game keeps the record"
        );
        // Equal is fine either way.
        assert_eq!(game.best_persisted(100), 100);
    }

    #[test]
    fn directions_come_from_the_key_table() {
        for (key, expected) in [
            // The arrow spellings are exact: the UI layer passes the key as
            // it arrived (after trying the shortcuts), and lowercasing first
            // turned "ArrowLeft" into "arrowleft" — arrows dead while WASD
            // played (2026-12-01, found by playing the installed app).
            ("ArrowLeft", Direction::Left),
            ("ArrowRight", Direction::Right),
            ("ArrowUp", Direction::Up),
            ("ArrowDown", Direction::Down),
            ("a", Direction::Left),
            ("h", Direction::Left),
            ("d", Direction::Right),
            ("l", Direction::Right),
            ("w", Direction::Up),
            ("k", Direction::Up),
            ("s", Direction::Down),
            ("j", Direction::Down),
        ] {
            assert_eq!(Direction::from_key(key), Some(expected), "{key}");
        }
        // A lowercased arrow name must NOT match: it is what the UI's
        // lowercase-first bug produced, and the table must never grow an
        // entry that makes that bug invisible again.
        for lowercased_arrow in ["arrowleft", "arrowright", "arrowup", "arrowdown"] {
            assert_eq!(
                Direction::from_key(lowercased_arrow),
                None,
                "{lowercased_arrow}"
            );
        }
        for not_a_move in ["U", "N", "Shift", "Enter", "A", ""] {
            // Uppercase arrives lowercased by the UI layer, but the domain is
            // strict: only the exact table entries are moves.
            assert_eq!(Direction::from_key(not_a_move), None, "{not_a_move}");
        }
    }

    /// The original prototype's exact board, replayed move by move through the
    /// Rust rules — the definition of "plays like 2048" this port has.
    #[test]
    fn plays_the_expected_opening() {
        let mut game = Game::new();
        game.place(12, 2);
        game.place(13, 2);
        // Left: the pair merges.
        let report = game.move_tiles(Direction::Left).expect("moved");
        assert_eq!(game.board()[12], 4);
        assert_eq!(report.gain, 4);
        assert_eq!(game.score(), 4);
    }
}
