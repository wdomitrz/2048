//! The browser layer: the only file that talks to the DOM.
//!
//! Every decision — how tiles merge, what a move scores, when the game is
//! over, what the status line says, what is worth storing — was made in
//! [`crate::game2048`] and is unit tested there. What is left here is element
//! handles, attribute writes, listeners, the spawn RNG and the tile-spawn
//! choice, and nothing that could have been written down as a rule.
//!
//! Three things this file does deliberately:
//!
//! * **Sixteen fixed cells, rebuilt as one HTML string.** The board never
//!   changes shape, so the grid is built once and a render rewrites every
//!   face's class and text. There is no per-tile element identity to drift:
//!   the board on screen is a pure function of [`Game::board`], which is the
//!   lesson the chat-side prototype of this game taught the hard way.
//! * **One keyboard listener on the window, one pointer listener on the
//!   board.** The keys are translated in the domain ([`Direction::from_key`]);
//!   the pointer gestures (swipes) are read here, where the coordinates are.
//! * **The wall clock is the spawn RNG.** `Math.random` is available, but a
//!   seeded implementation over it makes the spawn choice a function the
//!   domain could own; keeping randomness here keeps `game2048.rs` free of
//!   `js-sys`, which is worth more than the indirection costs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    Document, Element, HtmlButtonElement, KeyboardEvent, PointerEvent, StorageManager, Window,
};

use crate::game2048::{Direction, Game, BEST_KEY, CELLS, STORAGE_KEY};

/// The app's whole mutable state, and the document it writes through.
///
/// `Rc<RefCell<_>>` because wasm has no threads and every handler below is a
/// plain closure rather than a `'static` thread. The rule that keeps this
/// honest: a handler borrows, mutates, drops the borrow, then renders. It
/// never renders from inside a borrow.
type Shared = Rc<RefCell<App>>;

/// The scope this app's worker is registered for.
///
/// Stated rather than inherited, and the one string that has to agree with
/// `src/service-worker.js`: the worker resolves its own directory the same
/// way, from `self.location`.
const SCOPE: &str = "./";

/// Swipes shorter than this are taps, not moves, in CSS pixels.
const SWIPE_MIN_PX: f64 = 24.0;

/// The points of a pointer gesture in progress.
struct Swipe {
    x: f64,
    y: f64,
}

/// Everything one running app holds.
struct App {
    window: Window,
    document: Document,
    game: Game,
    /// The best score this browser remembers. Loaded once; written up, never
    /// down (the domain's [`Game::best_persisted`] decides).
    best: u32,
    /// The board element, holding the sixteen cell faces.
    board: Option<Element>,
    /// The pointer gesture in progress, when there is one.
    swipe: Option<Swipe>,
    /// Whether a merge gain is pending display, so the score box animates
    /// only on a move that scored.
    last_gain: u32,
}

/// Start the app.
///
/// Runs automatically when the page's dynamic import resolves, because the
/// loader in `ui.html` is `import('./app.js').then(m => m.default())` and
/// `default` is this start function.
///
/// # Errors
///
/// Fails only when the document is not there at all — a browser without a
/// `window` or a `document` is not a page this app can run in. A missing
/// element inside the shell degrades a feature rather than failing startup.
#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("no document"))?;

    let app: Shared = Rc::new(RefCell::new(App::build(&window, &document)?));
    {
        let mut app = app.borrow_mut();
        app.spawn_opening_tiles();
        app.paint();
    }
    bind(&document, &app);
    announce_version();

    // By value, not by reference: the future outlives this function, so it has
    // to own what it holds. This is the same rule the event closures follow.
    let offline = window.clone();
    spawn_local(keep_offline(offline));
    Ok(())
}

impl App {
    /// Build the app: restore a game if there is one, otherwise start empty
    /// (the opening tiles are spawned by [`App::spawn_opening_tiles`] once the
    /// struct exists).
    fn build(window: &Window, document: &Document) -> Result<Self, JsValue> {
        let game = stored_game(window).unwrap_or_default();
        let mut app = Self {
            window: window.clone(),
            document: document.clone(),
            game,
            best: stored_best(window),
            board: None,
            swipe: None,
            last_gain: 0,
        };
        app.board =
            Some(element(&app.document, "board").ok_or_else(|| JsValue::from_str("no #board"))?);
        Ok(app)
    }

    /// A restored game may be short of its opening tiles (it has at least one
    /// — [`Game::from_stored`] refuses an empty board) and a fresh one has
    /// none; the game begins with two, so top up to exactly two tiles.
    ///
    /// Spawned on cells chosen by [`random_cell`] with values from
    /// [`random_spawn`], the domain's 90/10 rule.
    fn spawn_opening_tiles(&mut self) {
        let mut tiles = self.game.board().iter().filter(|&&v| v != 0).count();
        while tiles < 2 {
            let cell = random_cell(&self.game);
            let value = random_spawn();
            if !self.game.place(cell, value) {
                break;
            }
            tiles += 1;
        }
    }

    /// One move, from a direction the input layer chose.
    ///
    /// The whole application loop: move, spawn, store, paint. A no-op move
    /// says so in the status line and touches nothing else — no spawn, no
    /// save, no repaint (the board did not change).
    fn play(&mut self, direction: Direction) {
        let Some(report) = self.game.move_tiles(direction) else {
            self.say(words().blocked);
            return;
        };
        self.last_gain = report.gain;
        let spawned = self.spawn_tile();
        self.save();
        self.paint();
        if let Some(cell) = spawned {
            self.pop(&[cell], "spawn");
        }
        let merges: Vec<usize> = report
            .merged_cells
            .iter()
            .enumerate()
            .filter(|(_, &merged)| merged)
            .map(|(cell, _)| cell)
            .collect();
        self.pop(&merges, "pop");
        self.finish();
    }

    /// One random tile onto a random empty cell. Returns the cell, so the
    /// caller can animate exactly it.
    fn spawn_tile(&mut self) -> Option<usize> {
        let cell = random_cell(&self.game);
        let value = random_spawn();
        self.game.place(cell, value).then_some(cell)
    }

    /// The end-of-move decisions, in the domain's words. A game that is over
    /// says so and stops; a first win says so once and offers to continue
    /// through the same input as before.
    fn finish(&mut self) {
        if self.game.is_over() {
            self.say(words().lost);
            return;
        }
        if self.game.has_won() {
            // `words().won` carries the score, so it is composed here.
            self.say(&format!("{} {}", words().won, self.game.score()));
        }
    }

    /// Mark cells with an animation class, then retire the class.
    ///
    /// Classes are presentation, decided here; the board's content is always
    /// a full repaint from state (see [`App::paint`]), so a class can never
    /// carry state. The class is removed on the next paint, and added again
    /// only when its event happens again.
    fn pop(&self, cells: &[usize], class: &str) {
        let Some(board) = &self.board else { return };
        let faces = board.children();
        for &cell in cells {
            let Ok(index) = u32::try_from(cell) else {
                continue;
            };
            let Some(node) = faces.item(index) else {
                continue;
            };
            let Some(face) = node.first_element_child() else {
                continue;
            };
            let mut name = face.class_name();
            if !name.contains(class) {
                name.push(' ');
                name.push_str(class);
                face.set_class_name(name.as_str());
            }
        }
    }

    /// Draw the current state into the shell.
    ///
    /// Every text node and every attribute this app owns is written here, from
    /// the state, on every change. Nothing in the DOM is a source of truth.
    /// The board is rebuilt as one HTML string — sixteen cells is far too few
    /// to warrant incremental painting, and one parse beats sixteen rewrites.
    fn paint(&mut self) {
        // Score and best, with the best following this game up but never down.
        set_text(&self.document, "score", &self.game.score().to_string());
        self.best = self.game.best_persisted(self.best);
        set_text(&self.document, "best", &self.best.to_string());

        // Undo is available exactly when a move exists to undo.
        if let Some(undo) = button(&self.document, "undo") {
            undo.set_disabled(self.game.score() == 0 && self.tiles() <= 2);
        }

        // The board, from the domain's own descriptions.
        if let Some(board) = &self.board {
            board.set_inner_html(&board_html(self.game.board()));
        }
    }

    /// The number of tiles on the board.
    fn tiles(&self) -> usize {
        self.game.board().iter().filter(|&&v| v != 0).count()
    }

    /// Say one thing on the status line, in the app's own wording.
    fn say(&self, text: &str) {
        let Some(status) = element(&self.document, "status") else {
            return;
        };
        status.set_text_content(Some(text));
        // A colour is presentation, so it is a class — but which class is a
        // decision, so it is made here and nowhere else.
        status.set_class_name(if self.game.is_over() {
            "lost"
        } else if self.game.has_won() {
            "win"
        } else {
            ""
        });
    }

    /// Undo one move: restore the board, the score and the win flag the move
    /// started from, and say so. The stored game follows, so an undo survives
    /// a reload.
    fn undo(&mut self) {
        if !self.game.undo() {
            return;
        }
        self.last_gain = 0;
        self.save();
        self.paint();
        self.say(words().undone);
    }

    /// A fresh board, and the storage that goes with it.
    fn new_game(&mut self) {
        self.game = Game::new();
        self.spawn_opening_tiles();
        self.last_gain = 0;
        self.save();
        self.paint();
        self.say(words().fresh);
    }

    /// Persist the game and the best score, or leave no trace for a board
    /// nobody touched (the template's storage rule).
    fn save(&self) {
        let Some(storage) = self.window.local_storage().ok().flatten() else {
            return;
        };
        match self.game.to_stored_if_touched() {
            Some(value) => {
                if let Err(error) = storage.set_item(STORAGE_KEY, &value) {
                    warn("could not save the game", &error);
                }
            }
            None => {
                if let Err(error) = storage.remove_item(STORAGE_KEY) {
                    warn("could not clear the saved game", &error);
                }
            }
        }
        let best = self.game.best_persisted(self.best);
        let value = best.to_string();
        if let Err(error) = storage.set_item(BEST_KEY, &value) {
            warn("could not save the best score", &error);
        }
    }
}

/// The words the app shows, in one place.
///
/// The template's rule: one function owns every word the app says about its
/// state, so a wording change cannot leave one string behind.
fn words() -> Words {
    Words {
        blocked: "No move that way.",
        undone: "Move undone.",
        fresh: "",
        won: "2048! Score:",
        lost: "No moves left.",
    }
}

struct Words {
    blocked: &'static str,
    undone: &'static str,
    fresh: &'static str,
    won: &'static str,
    lost: &'static str,
}

/// One cell's face, from the domain's numbers.
///
/// Nothing a reader typed reaches this string — it is digits, fixed class
/// names and nothing else — which is why it needs no escaping.
fn face_html(value: u32) -> String {
    if value == 0 {
        return String::new();
    }
    let class = if value > 2048 { "tbig" } else { "t" };
    format!(
        "<div class=\"face {class}{value}\" data-len=\"{}\">{value}</div>",
        value.to_string().len()
    )
}

/// The whole board as one HTML string: sixteen cells, each with its face.
fn board_html(cells: &[u32; CELLS]) -> String {
    let mut html = String::with_capacity(cells.len() * 48);
    for &value in cells {
        html.push_str("<div class=\"cell\">");
        html.push_str(&face_html(value));
        html.push_str("</div>");
    }
    html
}

/// Bind the buttons, the keyboard and the swipes.
///
/// Handlers mutate the state and then call `paint`. That is the whole
/// application loop; there is no framework, no virtual DOM and no diffing.
fn bind(document: &Document, app: &Shared) {
    for (id, action) in [("undo", Action::Undo), ("new", Action::New)] {
        let state = Rc::clone(app);
        let document = document.clone();
        let closure = Closure::<dyn FnMut()>::new(move || {
            let mut app = state.borrow_mut();
            match action {
                Action::Undo => app.undo(),
                Action::New => app.new_game(),
            }
            drop(app);
        });
        let Some(button) = button(&document, id) else {
            warn(
                &format!("the shell has no #{id}"),
                &JsValue::from_str("missing"),
            );
            continue;
        };
        let _ = button.add_event_listener_with_callback("click", closure.as_ref().unchecked_ref());
        closure.forget();
    }

    // The keyboard: arrows, WASD and HJKL, U for undo, N for a new game. One
    // listener on the window, because the board is not always focused and the
    // game is the page.
    let state = Rc::clone(app);
    let keydown = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |event: KeyboardEvent| {
        if event.ctrl_key() || event.meta_key() || event.alt_key() {
            return;
        }
        let key = event.key();
        let lowered = key.to_ascii_lowercase();
        // The u/n shortcuts match the lowercased key, so a held Shift does
        // not take the move; the direction table is tried with the key *as
        // it arrived* first — `ArrowLeft` lowercased is `arrowleft`, which
        // matches nothing, and arrows were dead (2026-12-01, found by
        // playing the installed app) — then lowercased, so a shifted WASD
        // key still plays.
        if key == "u" || lowered == "u" {
            event.prevent_default();
            state.borrow_mut().undo();
            return;
        }
        if key == "n" || lowered == "n" {
            event.prevent_default();
            state.borrow_mut().new_game();
            return;
        }
        if let Some(direction) = Direction::from_key(&key).or_else(|| Direction::from_key(&lowered))
        {
            event.prevent_default();
            state.borrow_mut().play(direction);
        }
    });
    bind_to_window(&keydown);
    keydown.forget();

    // Swipes, read off the board so a swipe elsewhere on the page does nothing.
    let state = Rc::clone(app);
    let document_for_touch = document.clone();
    let pointer_down = Closure::<dyn FnMut(PointerEvent)>::new(move |event: PointerEvent| {
        let mut app = state.borrow_mut();
        app.swipe = Some(Swipe {
            x: event.client_x().into(),
            y: event.client_y().into(),
        });
    });
    if let Some(board) = element(&document_for_touch, "board") {
        let _ = board
            .add_event_listener_with_callback("pointerdown", pointer_down.as_ref().unchecked_ref());
    }
    pointer_down.forget();

    let state = Rc::clone(app);
    let document_for_up = document.clone();
    let pointer_up = Closure::<dyn FnMut(PointerEvent)>::new(move |event: PointerEvent| {
        let Some(start) = state.borrow_mut().swipe.take() else {
            return;
        };
        let dx = f64::from(event.client_x()) - start.x;
        let dy = f64::from(event.client_y()) - start.y;
        if dx.abs() < SWIPE_MIN_PX && dy.abs() < SWIPE_MIN_PX {
            return;
        }
        let direction = if dx.abs() > dy.abs() {
            if dx > 0.0 {
                Direction::Right
            } else {
                Direction::Left
            }
        } else if dy > 0.0 {
            Direction::Down
        } else {
            Direction::Up
        };
        state.borrow_mut().play(direction);
    });
    if let Some(board) = element(&document_for_up, "board") {
        let _ = board
            .add_event_listener_with_callback("pointerup", pointer_up.as_ref().unchecked_ref());
    }
    pointer_up.forget();
}

/// The two toolbar actions, for [`bind`]'s dispatch table.
enum Action {
    Undo,
    New,
}

fn bind_to_window(keydown: &Closure<dyn FnMut(KeyboardEvent)>) {
    let Some(window) = web_sys::window() else {
        return;
    };
    listen(&window, "keydown", keydown.as_ref().unchecked_ref());
}

/// Attach a listener, reporting rather than panicking when it cannot.
///
/// `window`, `document` and an element are three different types with the same
/// event interface, which is why this casts to `EventTarget` rather than taking
/// one concrete type. A target that is somehow not one is a warning, not a
/// panic: the app still runs without that listener.
fn listen<T: JsCast>(target: &T, event: &str, callback: &js_sys::Function) {
    let Some(target) = target.dyn_ref::<web_sys::EventTarget>() else {
        warn("not an event target", &JsValue::from_str(event));
        return;
    };
    if let Err(error) = target.add_event_listener_with_callback(event, callback) {
        warn("could not bind an event listener", &error);
    }
}

/// A document element, or `None`.
///
/// Never panics: the shell is a separate file that someone will edit, and a
/// missing id should degrade the app, not abort it.
fn element(document: &Document, id: &str) -> Option<Element> {
    document.get_element_by_id(id)
}

/// The typed form of [`element`], so button methods are available without a cast.
fn button(document: &Document, id: &str) -> Option<HtmlButtonElement> {
    element(document, id)?.dyn_into().ok()
}

/// Replace an element's text.
fn set_text(document: &Document, id: &str, text: &str) {
    if let Some(element) = element(document, id) {
        element.set_text_content(Some(text));
    }
}

/// Report something recoverable. Never a panic, never silent.
fn warn(context: &str, error: &JsValue) {
    web_sys::console::warn_2(&JsValue::from_str(context), error);
}

/// The version this build is, on the debug channel.
///
/// Called once at startup, and it is the only reason [`crate::VERSION`] is
/// reachable code: an unused constant is dropped, and a redeploy check needs the
/// string to exist in the shipped bytes to find it. The console is where a
/// developer looks, and where nothing a reader sees is affected.
fn announce_version() {
    web_sys::console::info_1(&JsValue::from_str(&format!("version {}", crate::VERSION)));
}

/// A random empty cell, or `0` when the board is full (the caller then fails
/// to place, which is the correct outcome for a board with no room).
///
/// `Math.random` is the one place the app needs randomness, and the domain
/// stays free of `js-sys` because the choice is made here.
fn random_cell(game: &Game) -> usize {
    let empty = game.empty();
    if empty.is_empty() {
        return 0;
    }
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let pick = (js_sys::Math::random() * empty.len() as f64) as usize;
    pick % empty.len()
}

/// The value of a new tile: a 2 nine times out of ten, a 4 otherwise.
///
/// The 90/10 split is the game's own convention, expressed as the domain's
/// rule ([`Game::place`] accepts only 2 and 4) applied to a float drawn here.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn random_spawn() -> u32 {
    if js_sys::Math::random() < 0.9 {
        2
    } else {
        4
    }
}

/// The game saved by a previous visit, or `None`.
///
/// Every failure — no `localStorage`, no entry, unreadable text, a line written
/// by an older version — is the same answer: start a fresh board. A corrupt
/// entry must never be able to stop the app from starting.
fn stored_game(window: &Window) -> Option<Game> {
    let storage = window.local_storage().ok().flatten()?;
    let raw = storage.get_item(STORAGE_KEY).ok().flatten()?;
    Game::from_stored(&raw)
}

/// The remembered best score, or `0`.
///
/// Anything unreadable is no record, which is where a fresh install starts.
fn stored_best(window: &Window) -> u32 {
    window
        .local_storage()
        .ok()
        .flatten()
        .and_then(|storage| storage.get_item(BEST_KEY).ok().flatten())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// The whole offline story, on one spawned future: register this app's own
/// worker, release stale registrations, and ask the browser to keep the cache.
///
/// Nothing here reports success: a worker that registers is the app working
/// normally, and the template's rule stands — a line earns its place by telling
/// the reader something changed or something is wrong.
async fn keep_offline(window: Window) {
    match register_worker(&window).await {
        Ok(container) => release_stale_registrations(&window, &container).await,
        Err(error) => warn("offline support is unavailable", &error),
    }
    keep_storage(&window).await;
}

/// Ask the browser not to evict this app's cached files.
///
/// Cache Storage is evictable by default: under storage pressure a browser may
/// drop the copy that makes the app work offline, and the reader finds out on a
/// train. The request is a request — a browser may decline, and some do — so a
/// refusal is a normal condition and not something to report on the page.
async fn keep_storage(window: &Window) {
    let storage: StorageManager = window.navigator().storage();
    let Ok(promise) = storage.persist() else {
        return;
    };
    let _ = JsFuture::from(promise).await;
}

async fn register_worker(window: &Window) -> Result<web_sys::ServiceWorkerContainer, JsValue> {
    let container = window.navigator().service_worker();

    // The scope is stated rather than inherited: left to itself, a
    // registration's scope is the directory of the page that registered it —
    // right today, and silently wrong once the app is published elsewhere. A
    // worker registered for the whole origin answers for every page on it,
    // including pages that are not this app.
    let options = web_sys::RegistrationOptions::new();
    options.set_scope(SCOPE);
    let registration =
        JsFuture::from(container.register_with_options("./service-worker.js", &options))
            .await?
            .dyn_into::<web_sys::ServiceWorkerRegistration>()?;

    // A worker that was already waiting — a deploy that happened while the app
    // was closed — is the first case, and the one a phone hits most often.
    ask_waiting_worker_in(&registration);

    // The second case: this visit finds the update. `updatefound` fires, the
    // installing worker reaches `installed`, and only then is it waiting.
    let registration_for_update = registration.clone();
    let update_found = Closure::<dyn FnMut()>::new(move || {
        let Some(installing) = registration_for_update.installing() else {
            return;
        };
        let waiting_registration = registration_for_update.clone();
        let watched = installing.clone();
        let on_state = Closure::<dyn FnMut()>::new(move || {
            if watched.state() == web_sys::ServiceWorkerState::Installed {
                ask_waiting_worker_in(&waiting_registration);
            }
        });
        let _ = installing
            .add_event_listener_with_callback("statechange", on_state.as_ref().unchecked_ref());
        on_state.forget();
    });
    let _ = registration
        .add_event_listener_with_callback("updatefound", update_found.as_ref().unchecked_ref());
    update_found.forget();

    // …and, because the two cases above are both races the browser can lose, a
    // check of our own. `register()` resolving does not mean the update check it
    // started has finished, so an update that arrives a moment later fires
    // `updatefound` before the listener above exists — the new worker then sits
    // in `waiting` for as long as the app stays open, which is exactly how an
    // installed app stops receiving fixes. Asking for a check and looking again
    // when it resolves closes that window.
    if let Ok(promise) = registration.update() {
        let _ = JsFuture::from(promise).await;
    }
    ask_waiting_worker_in(&registration);

    // And the handover itself: when the new worker takes control, the page is
    // still the old version in memory, so reload — exactly once, or the page
    // would loop.
    let reloaded = Rc::new(Cell::new(false));
    let window = window.clone();
    let controller = Closure::<dyn FnMut()>::new(move || {
        if reloaded.replace(true) {
            return;
        }
        let _ = window.location().reload();
    });
    let _ = container
        .add_event_listener_with_callback("controllerchange", controller.as_ref().unchecked_ref());
    controller.forget();

    Ok(container)
}

/// Hand this app's own URLs back to the current worker.
///
/// A registration is kept by the browser, not by the tab, so it outlives the
/// page that made it and keeps answering for its scope until something
/// explicitly unregisters it. That is how a page on this origin comes to be
/// served by a worker installed for a *different* app, long after that app was
/// closed — and a reload, a newer version or a newer worker cannot fix it,
/// because the newer worker only takes control where its own scope reaches.
///
/// So: unregister any registration whose scope covers this app's directory but
/// is not this app's directory. Failures are ignored — this is best-effort
/// cleanup of state this app did not create, and a browser that refuses leaves
/// the reader no worse off.
async fn release_stale_registrations(window: &Window, container: &web_sys::ServiceWorkerContainer) {
    let Ok(registrations) = JsFuture::from(container.get_registrations()).await else {
        return;
    };
    let Ok(array) = registrations.dyn_into::<js_sys::Array>() else {
        return;
    };

    // This app's own directory, as an absolute URL with a trailing slash.
    let Ok(home) = window.location().href() else {
        return;
    };
    let Ok(ours) = web_sys::Url::new_with_base(&home, "./") else {
        return;
    };
    let ours = ours.href();

    for entry in array.iter() {
        let Ok(registration) = entry.dyn_into::<web_sys::ServiceWorkerRegistration>() else {
            continue;
        };
        let scope = registration.scope();
        // Leave alone any scope that is this app's own, or narrower: a sibling
        // app mounted inside this directory is legitimate and separate, and
        // nothing there can intercept us.
        if ours.starts_with(&scope) {
            continue;
        }
        // What is left is a scope that is a *strict* prefix of ours: a worker
        // that would be consulted for this app's URLs while registered for more
        // of the origin. Only our own worker qualifies — a different app's
        // worker lives in a different directory, so unregistering it would break
        // the app it belongs to.
        let script = registration
            .active()
            .map(|worker| worker.script_url())
            .unwrap_or_default();
        if script_belongs_to_app(&script, &ours) {
            match registration.unregister() {
                Ok(promise) => {
                    let _ = JsFuture::from(promise).await;
                }
                Err(error) => warn("stale service worker could not be released", &error),
            }
        }
    }
}

/// Whether the worker script at `script` is this app's own worker, registered
/// for more of the origin than this app's directory.
///
/// A wider scope means the script sits at the root of this app's own directory
/// rather than below it: a sibling app's worker is in a sibling directory and
/// does not match. `strip_suffix`, not `trim_end_matches` — the latter strips a
/// *set of characters*, so it would eat a directory named `...e-worker.js` and
/// call it ours.
fn script_belongs_to_app(script: &str, ours: &str) -> bool {
    match web_sys::Url::new(script) {
        Ok(url) => url.href().strip_suffix("service-worker.js") == Some(ours),
        Err(_) => false,
    }
}

/// Ask a waiting worker to take over.
///
/// The message is the whole protocol: the worker's `skipWaiting` answers this
/// and nothing else, so an update never swaps the app's code under a live tab
/// — only a page that has decided it can be reloaded asks for the swap.
fn ask_waiting_worker_in(registration: &web_sys::ServiceWorkerRegistration) {
    if let Some(waiting) = registration.waiting() {
        if let Err(error) = waiting.post_message(&JsValue::from_str("SKIP_WAITING")) {
            warn("could not hand over to the new version", &error);
        }
    }
}
