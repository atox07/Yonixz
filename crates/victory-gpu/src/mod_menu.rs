//! Requests sent from the F7 overlay to the title's task queue.
// Adapted from ReVIctory by ReTerryDavis and contributors (GPL-3.0).
// https://github.com/ReTerryDavis/ReVIctory

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Asked, not taken by the game yet.
    Waiting,
    /// The game took it and applied it, and the levels read back hold it.
    Applied,
    /// Refused or put back, with the reason in the text.
    Refused,
}

/// An action in the Yonixz offline mod menu. The HLE side
/// (`victory_hle::title_cheats`) makes it with the game's own functions, on
/// the game's update.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cheat {
    /// The player's health back to full.
    Heal,
    /// No wanted level.
    ClearWanted,
    /// One star more.
    WantedUp,
    /// One star less.
    WantedDown,
    /// The player's vehicle repaired.
    RepairVehicle,
    /// The next weather.
    NextWeather,
    /// The clock moved on to this hour (0-23), as the game skips time.
    SetHour(u8),
    /// One of the game's own cheat vehicles spawned in front of the player:
    /// the index in [`CHEAT_VEHICLES`].
    SpawnVehicle(u8),
    /// Cash added to the player's inventory by the game's own reward path.
    AddCash,
    /// God mode turned on (`true`) or off: the player's health refilled on
    /// the game's update while on.
    GodMode(bool),
}

/// The game's cheat vehicles the Cheats tab spawns: the number of the
/// game's dormant cheat (7-15; 12 spawns the same model as 7 and is left
/// out) and what the menu calls it. The model names are not in the game's
/// code (64-bit model hashes only, `victory_hle::title_cheats`).
pub const CHEAT_VEHICLES: [(u8, &str); 8] =
    [(7, "No. 7"), (8, "No. 8"), (9, "No. 9"), (10, "No. 10"), (11, "No. 11"), (13, "No. 13"), (14, "No. 14"), (15, "No. 15")];

impl Cheat {
    /// Each kind of cheat once (a time of day stands for all hours).
    pub const ALL: [Cheat; 10] = [
        Cheat::Heal,
        Cheat::ClearWanted,
        Cheat::WantedUp,
        Cheat::WantedDown,
        Cheat::RepairVehicle,
        Cheat::NextWeather,
        Cheat::SetHour(0),
        Cheat::SpawnVehicle(0),
        Cheat::AddCash,
        Cheat::GodMode(false),
    ];

    /// A number for passing through the game's task queue: the kind in the
    /// low byte, its value (an hour, a vehicle, on or off) above it.
    pub fn code(self) -> u32 {
        match self {
            Cheat::Heal => 0,
            Cheat::ClearWanted => 1,
            Cheat::WantedUp => 2,
            Cheat::WantedDown => 3,
            Cheat::RepairVehicle => 4,
            Cheat::NextWeather => 5,
            Cheat::SetHour(h) => 6 | u32::from(h % 24) << 8,
            Cheat::SpawnVehicle(i) => 7 | u32::from(i) << 8,
            Cheat::AddCash => 8,
            Cheat::GodMode(on) => 9 | u32::from(on) << 8,
        }
    }

    pub fn from_code(code: u32) -> Option<Cheat> {
        match code & 0xff {
            6 => Some(Cheat::SetHour(((code >> 8) % 24) as u8)),
            7 => ((code >> 8) < CHEAT_VEHICLES.len() as u32).then_some(Cheat::SpawnVehicle((code >> 8) as u8)),
            9 if code >> 8 <= 1 => Some(Cheat::GodMode(code >> 8 == 1)),
            kind if code >> 8 == 0 => Cheat::ALL.get(kind as usize).copied().filter(|c| !c.has_value()),
            _ => None,
        }
    }

    /// The cheat without its value (what availability and outcomes are
    /// kept by).
    pub fn kind(self) -> Cheat {
        match self {
            Cheat::SetHour(_) => Cheat::SetHour(0),
            Cheat::SpawnVehicle(_) => Cheat::SpawnVehicle(0),
            Cheat::GodMode(_) => Cheat::GodMode(false),
            c => c,
        }
    }

    /// Whether the cheat carries a value (its code has bits above the kind).
    fn has_value(self) -> bool {
        matches!(self, Cheat::SetHour(_) | Cheat::SpawnVehicle(_) | Cheat::GodMode(_))
    }

    /// What the menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            Cheat::Heal => "Heal",
            Cheat::ClearWanted => "Clear wanted level",
            Cheat::WantedUp => "Wanted level +1",
            Cheat::WantedDown => "Wanted level -1",
            Cheat::RepairVehicle => "Repair vehicle",
            Cheat::NextWeather => "Next weather",
            Cheat::SetHour(_) => "Time of day",
            Cheat::SpawnVehicle(_) => "Spawn a cheat vehicle",
            Cheat::AddCash => "Add cash",
            Cheat::GodMode(_) => "God mode",
        }
    }
}


type Availability = Vec<(Cheat, Result<(), String>)>;
static AVAILABLE: OnceLock<Availability> = OnceLock::new();
static QUEUE: Mutex<VecDeque<Cheat>> = Mutex::new(VecDeque::new());
static PENDING: AtomicBool = AtomicBool::new(false);
static GOD_MODE: AtomicBool = AtomicBool::new(false);
static REVISION: AtomicU32 = AtomicU32::new(0);
static RESULT: Mutex<Option<(Cheat, Outcome, String)>> = Mutex::new(None);

pub fn enable(availability: Vec<(Cheat, Result<(), String>)>) {
    let _ = AVAILABLE.set(availability);
}

pub fn cheats_enabled() -> bool {
    AVAILABLE.get().is_some()
}

pub fn cheats_pending() -> bool {
    PENDING.load(Relaxed)
}

pub fn set_god_mode(on: bool) {
    GOD_MODE.store(on, Relaxed);
    REVISION.fetch_add(1, Relaxed);
}

pub(super) fn god_mode() -> bool {
    GOD_MODE.load(Relaxed)
}

pub(super) fn revision() -> u32 {
    REVISION.load(Relaxed)
}

pub(super) fn result() -> Option<(Cheat, Outcome, String)> {
    RESULT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn cheat_outcome(cheat: Cheat, outcome: Outcome, text: String) {
    *RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some((cheat, outcome, text));
    REVISION.fetch_add(1, Relaxed);
}

/// Called by the overlay. Hold the queue lock until the waiting message
/// is written so a fast completion cannot be overwritten by it.
pub(super) fn request(cheat: Cheat) {
    let Some((_, availability)) = AVAILABLE.get().and_then(|actions| actions.iter().find(|(kind, _)| *kind == cheat.kind())) else {
        return;
    };
    if let Err(why) = availability {
        cheat_outcome(cheat, Outcome::Refused, why.clone());
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if queue.len() == 4 {
        cheat_outcome(cheat, Outcome::Refused, "THE GAME STILL HAS ACTIONS WAITING".to_owned());
        return;
    }
    queue.push_back(cheat);
    cheat_outcome(cheat, Outcome::Waiting, "WAITING FOR THE GAME UPDATE".to_owned());
    PENDING.store(true, Relaxed);
}

pub fn take_cheat_request() -> Option<Cheat> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let taken = queue.pop_front();
    PENDING.store(!queue.is_empty(), Relaxed);
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_actions_round_trip_through_the_game_queue_capture() {
        for action in Cheat::ALL.into_iter().chain([
            Cheat::SetHour(23),
            Cheat::SpawnVehicle(7),
            Cheat::GodMode(true),
        ]) {
            assert_eq!(Cheat::from_code(action.code()), Some(action));
        }
        assert_eq!(Cheat::from_code(Cheat::SpawnVehicle(8).code()), None);
    }
}
