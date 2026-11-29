//! VibeBattle game rules, shared by the native referee and the browser (WASM) replay decoder.
//!
//! Each game lives in its own module. [`Arena`] dispatches by game; [`recording`] and
//! [`timeline`] write and read `.vibe` files. Format 1 is Depot Dash only (kept byte-for-byte for
//! existing replays); format 2 adds a game byte:
//!
//! ```text
//! v1: "VIBE" 0x01 | seed u64 LE | turns u8 | turns × 4 action bytes
//! v2: "VIBE" 0x02 | game u8 | seed u64 LE | turns u8 | turns × 4 action bytes
//! ```

use serde_json::{json, Value};

pub mod depot_dash;
pub mod snakes;

/// Kept for callers that only know Depot Dash.
pub use depot_dash::{World, ENGINE};

pub const MAX_TURNS: usize = 60;
/// Turns of the sandbox check match: a full game, so every version shows how it really plays.
pub const SANDBOX_TURNS: usize = 60;
pub const SEATS: usize = 4;
pub const RULES_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Game {
    DepotDash,
    Snakes,
}

impl Game {
    pub const ALL: [Game; 2] = [Self::Snakes, Self::DepotDash];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            depot_dash::NAME => Some(Self::DepotDash),
            snakes::NAME => Some(Self::Snakes),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DepotDash => depot_dash::NAME,
            Self::Snakes => snakes::NAME,
        }
    }

    pub fn engine(self) -> &'static str {
        match self {
            Self::DepotDash => depot_dash::ENGINE,
            Self::Snakes => snakes::ENGINE,
        }
    }

    pub fn builtins(self) -> &'static [&'static str] {
        match self {
            Self::DepotDash => &depot_dash::BUILTINS,
            Self::Snakes => &snakes::BUILTINS,
        }
    }

    pub fn format_version(self) -> u8 {
        match self {
            Self::DepotDash => 1,
            Self::Snakes => 2,
        }
    }

    /// Largest action byte a recording of this game may hold.
    fn max_action(self) -> u8 {
        match self {
            Self::DepotDash => 5,
            Self::Snakes => snakes::STAY,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::DepotDash => 1,
            Self::Snakes => 2,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::DepotDash),
            2 => Some(Self::Snakes),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::DepotDash => "Depot Dash",
            Self::Snakes => "Snake Arena",
        }
    }

    /// Bot replies the game accepts: `{"move": <one of these>}`.
    pub fn moves(self) -> &'static [&'static str] {
        match self {
            Self::DepotDash => &["wait", "north", "south", "west", "east"],
            Self::Snakes => &["straight", "north", "south", "west", "east", "stay"],
        }
    }

    /// What the runner offers for this game, for clients that discover games at runtime.
    pub fn describe(self) -> Value {
        json!({
            "name": self.name(),
            "title": self.title(),
            "engine_version": self.engine(),
            "rules_version": RULES_VERSION,
            "recording_format": self.format_version(),
            "seats": SEATS,
            "max_turns": MAX_TURNS,
            "sandbox_turns": SANDBOX_TURNS,
            "builtins": self.builtins(),
            "action": {"move": self.moves()},
            "modes": ["sandbox", "ranked", "exhibition"],
        })
    }

    /// Parses a bot reply into an action byte, or `None` for an invalid action.
    pub fn parse_action(self, value: &Value) -> Option<u8> {
        match self {
            Self::DepotDash => depot_dash::parse_action(value),
            Self::Snakes => snakes::parse_action(value),
        }
    }
}

/// One running match of any game.
#[derive(Clone)]
pub enum Arena {
    DepotDash(depot_dash::World),
    Snakes(snakes::World),
}

impl Arena {
    pub fn new(game: Game, seed: u64) -> Self {
        match game {
            Game::DepotDash => Self::DepotDash(depot_dash::World::new(seed)),
            Game::Snakes => Self::Snakes(snakes::World::new(seed)),
        }
    }

    pub fn turn(&self) -> usize {
        match self {
            Self::DepotDash(w) => w.turn,
            Self::Snakes(w) => w.turn,
        }
    }

    pub fn observation(&self, seat: usize, limit: usize) -> Value {
        match self {
            Self::DepotDash(w) => w.observation(seat, limit),
            Self::Snakes(w) => w.observation(seat, limit),
        }
    }

    pub fn step(&mut self, moves: [u8; 4]) {
        match self {
            Self::DepotDash(w) => w.step(moves),
            Self::Snakes(w) => w.step(moves),
        }
    }

    pub fn builtin(&self, seat: usize, bot: &str) -> u8 {
        match self {
            Self::DepotDash(w) => w.builtin(seat, bot),
            Self::Snakes(w) => w.builtin(seat, bot),
        }
    }

    pub fn events(&self) -> &[Value] {
        match self {
            Self::DepotDash(w) => &w.events,
            Self::Snakes(w) => &w.events,
        }
    }

    pub fn placements(&self) -> Value {
        match self {
            Self::DepotDash(w) => w.placements(),
            Self::Snakes(w) => w.placements(),
        }
    }

    /// Whether the seat still takes part; a crashed snake's bot is no longer asked for moves.
    pub fn playing(&self, seat: usize) -> bool {
        match self {
            Self::DepotDash(_) => true,
            Self::Snakes(w) => w.snakes[seat].alive,
        }
    }

    /// The match may end before the turn limit (Snake Arena: one snake or none left).
    pub fn finished(&self) -> bool {
        match self {
            Self::DepotDash(_) => false,
            Self::Snakes(w) => w.finished(),
        }
    }

    fn frame(&self) -> Value {
        match self {
            Self::DepotDash(w) => serde_json::to_value(w),
            Self::Snakes(w) => serde_json::to_value(w),
        }
        .unwrap_or(Value::Null)
    }
}

pub fn recording(game: Game, seed: u64, actions: &[[u8; 4]]) -> Vec<u8> {
    let mut out = b"VIBE".to_vec();
    out.push(game.format_version());
    if game.format_version() >= 2 {
        out.push(game.code());
    }
    out.extend(seed.to_le_bytes());
    out.push(actions.len() as u8);
    for turn in actions {
        out.extend(turn);
    }
    out
}

/// Header of a `.vibe` file: game, seed, turn count and the offset of the action stream.
fn header(bytes: &[u8]) -> Result<(Game, u64, usize, usize), &'static str> {
    if bytes.len() < 5 || &bytes[..4] != b"VIBE" {
        return Err("unsupported recording");
    }
    let (game, at) = match bytes[4] {
        1 => (Game::DepotDash, 5),
        2 => (
            Game::from_code(*bytes.get(5).ok_or("invalid recording")?).ok_or("unsupported game")?,
            6,
        ),
        _ => return Err("unsupported recording"),
    };
    if bytes.len() < at + 9 {
        return Err("invalid recording");
    }
    let seed = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let turns = bytes[at + 8] as usize;
    Ok((game, seed, turns, at + 9))
}

pub fn timeline(bytes: &[u8], from: usize, limit: usize) -> Result<Value, &'static str> {
    let (game, seed, turns, start) = header(bytes)?;
    if turns > MAX_TURNS
        || bytes.len() != start + turns * 4
        || bytes[start..].iter().any(|&a| a > game.max_action())
    {
        return Err("invalid recording");
    }
    let mut arena = Arena::new(game, seed);
    let mut frames = vec![];
    if from == 0 && limit > 0 {
        frames.push(arena.frame());
    }
    for actions in bytes[start..].as_chunks::<4>().0 {
        arena.step(*actions);
        if arena.turn() >= from && frames.len() < limit {
            frames.push(arena.frame());
        }
    }
    let mut value = json!({
        "game": game.name(), "engine": game.engine(), "turns": turns, "frames": frames,
        "placements": arena.placements(),
    });
    match game {
        Game::DepotDash => {
            value["width"] = json!(depot_dash::WIDTH);
            value["height"] = json!(depot_dash::HEIGHT);
            value["depots"] = json!(depot_dash::DEPOTS);
        }
        Game::Snakes => {
            value["width"] = json!(snakes::WIDTH);
            value["height"] = json!(snakes::HEIGHT);
        }
    }
    Ok(value)
}

/// Plays a whole match with built-in bots on every seat (no sandboxes). For local previews.
pub fn simulate_builtins(game: Game, seed: u64, turns: usize) -> (Arena, Vec<[u8; 4]>) {
    let mut arena = Arena::new(game, seed);
    let bots = game.builtins();
    let mut actions = vec![];
    while arena.turn() < turns.min(MAX_TURNS) && !arena.finished() {
        let moves = [0, 1, 2, 3].map(|seat| arena.builtin(seat, bots[seat % bots.len()]));
        arena.step(moves);
        actions.push(moves);
    }
    (arena, actions)
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn decode_replay(bytes: &[u8]) -> Result<String, String> {
    timeline(bytes, 0, MAX_TURNS + 1)
        .map(|value| value.to_string())
        .map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_reconstructs_state_and_fault() {
        let mut world = World::new(137);
        let turns = [[1, 2, 3, 4], [5, 4, 2, 1]];
        for actions in turns {
            world.step(actions);
        }
        let bytes = recording(Game::DepotDash, 137, &turns);
        assert_eq!(&bytes[..5], b"VIBE\x01", "Depot Dash keeps format 1");
        let replay = timeline(&bytes, 2, 1).unwrap();
        assert_eq!(replay["frames"][0], serde_json::to_value(world).unwrap());
        assert!(timeline(&bytes[..bytes.len() - 1], 0, 3).is_err());
    }

    #[test]
    fn snake_replay_matches_the_live_match() {
        let (arena, actions) = simulate_builtins(Game::Snakes, 2026, 60);
        let bytes = recording(Game::Snakes, 2026, &actions);
        assert_eq!(&bytes[..6], b"VIBE\x02\x02");
        let replay = timeline(&bytes, 0, 61).unwrap();
        assert_eq!(replay["game"], "snakes");
        assert_eq!(
            replay["frames"].as_array().unwrap().len(),
            actions.len() + 1
        );
        assert_eq!(replay["frames"][actions.len()], arena.frame());
        assert_eq!(replay["placements"], arena.placements());
    }

    #[test]
    fn rejects_bad_recordings() {
        let mut bytes = recording(Game::Snakes, 1, &[[0; 4]]);
        bytes[5] = 9;
        assert_eq!(timeline(&bytes, 0, 2).unwrap_err(), "unsupported game");
        assert!(timeline(b"VIBE\x03", 0, 1).is_err());
        let mut bytes = recording(Game::Snakes, 1, &[[0; 4]]);
        *bytes.last_mut().unwrap() = 7; // 6 is `stay`, 7 is nothing
        assert!(timeline(&bytes, 0, 2).is_err());
    }
}
