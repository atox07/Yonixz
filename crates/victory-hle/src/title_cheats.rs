//! The Yonixz F7 mod menu runs story-mode cheats on the game's update.
//!
//! Adapted from ReVIctory by ReTerryDavis and contributors (GPL-3.0).
//! https://github.com/ReTerryDavis/ReVIctory
//!
//! The game ships a code-side cheat table that its release build can no
//! longer reach (`+0x3013500` compares typed codes against an empty list;
//! the effects at `+0x63b6d10` are intact): the heal at `+0x30119e0`, the
//! wanted level up/down at `+0x3011bd0`/`+0x3011c10`, the weather at
//! `+0x3011cb0`, vehicles at `+0x3011ce0..`. Its entry hands the chosen cheat
//! to the game's task queue 4 (`+0x2e5b80` with a closure), which runs it
//! later on the game's update; so do we. The cheats' wrappers are not called
//! (they post a feed text that is in no text database, and mark a "cheat
//! used" state): we call the game functions inside them.
//!
//! | cheat | the game's function (image offsets) |
//! |---|---|
//! | Heal | `+0x2b83c90(ped)`: the health component's refill (its regeneration `+0x8fbb50` and respawn `+0x2816b80` call it), unless `+0x4e3fa30(id)` says no (the cheat's own guard). Read back: the component (`+0x1a596c0(ped, 0)`) +0x40 (health) and +0x38 (most) |
//! | Clear wanted | `+0x2367480(ped, 0, 1, 1, 1)`: set wanted level, which with 0 runs the clear `+0x2367780` |
//! | Wanted +1 / -1 | `+0x2367300(ped)` / `+0x2367cb0(ped)`. Read back: `+0x4f68b80(id)` +0x5f2c |
//! | Repair vehicle | the heal cheat's vehicle part: `+0x1d1b1c0(vehicle)`, then `+0x3d2e580` on each part of `+0x50572a0(id)` (+0xc4 count, +0xc8 list, 0x14 each) |
//! | Next weather | `+0x23720a0()`. Read back: `+0xab46190` / `+0xab46194` (the weather types blended from and to) |
//! | Time of day | `+0x30139e0(hour, 0, 0)`: the clock moved on to that hour, the date a day on when the hour has passed (what scripts skipping time reach through `+0x3cde620`), then set by `+0x1ab9b20` (also what loading a save calls, `+0x2880d50`). Read back: `+0xab5cdd0` hours, +4 minutes |
//! | Spawn a cheat vehicle | `+0x3011d30(model hash)`: the spawner cheats 7-15 call (their wrappers, compared at load, hold the hashes; 12 is 7's model again). It looks the model up (`+0x0bf810`), has it loaded at once (`+0x3b25440`) and, with more than 4 free slots in the pool `[+0xabbe8c8]` (+0xc minus +0x10), makes the vehicle 10 m in front of the player and 2 m up. Cheats 7 and 10 keep their wrappers' guard (not while `+0x98f78a9` is set or the player's vehicle's kind, +0xfa, is 12-14). Read back: the model index (`+0x0bf810`), the pool's free slots before and after |
//! | Add cash | the game's reward packages (`[+0xabb81f8]`, looked up by `+0x312600`): one whose only output is cash (item 0x7c407083), with no inputs, conditions or requirements, given to the player's inventory (`+0x2ede700`) as `+0x332fdd0` gives a package: `+0x1bdfa40(inventory, &id, &request, &flags)`, the request a `+0x670ed20` one (its transaction, `+0x1ce8d10`, adds the outputs). As many times as reach $100,000, at most 20. Read back: cash in the areas 0x96f2de61 and 0x545aa73a (`+0x2ee6510(inventory id, area)`, what the game's own payments read), the transaction ids (`[+0xab3cd80]`: refused) |
//! | God mode | while on, the heal's refill (`+0x2b83c90`, with its guard) whenever the health is below its most, at most every 250 ms on the game's update. Read back: the health before and after the last refill, how many so far |
//!
//! The player's ped is `[+0xab56e38]` (what every cheat acts on), the player's
//! vehicle `[+0xab760c8]`; an entity's id is at +0x9c. Every function and
//! the instructions that name these globals are compared at load. Only
//! threads with the title's task queues hand requests to queue 4.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use victory_gpu::mod_menu::{self as feed, Cheat, Outcome};

fn peek(address: usize, n: usize) -> Option<u64> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if n > 8 || address == 0 {
        return None;
    }
    let mut value = [0u8; 8];
    // SAFETY: the kernel copies at most eight bytes into `value`, and fails
    // where there is nothing to read.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), address as *const _, value.as_mut_ptr().cast(), n, std::ptr::null_mut())
    };
    (ok != 0).then(|| u64::from_le_bytes(value))
}

/// `[+0xab56e38]`: the player's ped.
const PLAYER_PED: usize = 0xab5_6e38;
/// `[+0xab760c8]`: the player's (current) vehicle.
const PLAYER_VEHICLE: usize = 0xab7_60c8;
/// The id of an entity, in it.
const ENTITY_ID: usize = 0x9c;
/// The task queue the game's cheats go to.
const PHASE: i32 = 4;

/// `+0x2e5b80(phase, closure)`: runs the closure on the game's task queue
/// `phase` (at once when the thread has no queues, or is in that phase).
const RUN_IN_PHASE: usize = 0x2e_5b80;
/// `+0xab56e40[phase]`: the phase whose queue the queue function takes
/// when the thread has none of its own for `phase` (-1: none; then it runs
/// the closure at once).
const PHASE_FALLBACK: usize = 0xab5_6e40;
/// A closure's manager that copies a 4-byte capture.
const COPY_U32: usize = 0x13b_41f0;
/// `ret`.
const NOTHING: usize = 0x4380;
const HEAL_GUARD: usize = 0x4e3_fa30;
const REFILL_HEALTH: usize = 0x2b8_3c90;
const HEALTH_OF: usize = 0x1a5_96c0;
const SET_WANTED: usize = 0x236_7480;
const WANTED_UP: usize = 0x236_7300;
const WANTED_DOWN: usize = 0x236_7cb0;
const WANTED_OF: usize = 0x4f6_8b80;
/// The wanted level in the component [`WANTED_OF`] gives.
const WANTED_LEVEL: usize = 0x5f2c;
const REPAIR_VEHICLE: usize = 0x1d1_b1c0;
const VEHICLE_PARTS: usize = 0x505_72a0;
const REPAIR_PART: usize = 0x3d2_e580;
const NEXT_WEATHER: usize = 0x237_20a0;
const WEATHER_FROM: usize = 0xab4_6190;
const WEATHER_TO: usize = 0xab4_6194;
/// `+0x30139e0(hours, minutes, seconds)`: the clock moved on to that time
/// (a day later when it is earlier than now), then set (`+0x1ab9b20`, its
/// thunk `+0x3013920`). Scripts reach it through `+0x3cde620`.
const ADVANCE_CLOCK: usize = 0x301_39e0;
/// The clock's time of day: hours, minutes, seconds (u32 each).
const CLOCK_TIME: usize = 0xab5_cdd0;

/// `+0x3011d30(model hash)`: the dormant cheats' vehicle spawner (cheats
/// 7-15 of the table at `+0x63b6d10` call it with a 64-bit model hash). It
/// looks the model up ([`MODEL_LOOKUP`]), asks for it to be loaded at once
/// (`+0x3b25440`) and, when the pool [`SPAWN_POOL`] has more than 4 free
/// slots and the model is loaded, has the vehicle made (`+0x7920b0`) 10 m
/// in front of the player (the ped's forward vector, +0x50, times 10) and
/// 2 m up. It starts with the cheats' per-frame notice `+0x30119a0` (an
/// interface of `[+0xa922f98]`, its vtable +0x30 then +0x180, at most once
/// a frame; what it records was not traced).
const SPAWN_VEHICLE: usize = 0x301_1d30;
/// `+0x0bf810(hash, &index, 0)`: the model registry's lookup (the hash map
/// at `+0x76d5cd0`): the model index (low 22 bits; all ones: none) and the
/// model's info (`+0x4e929d0`), or null.
const MODEL_LOOKUP: usize = 0x0b_f810;
/// A model index that names no model.
const NO_MODEL: u32 = 0x3f_ffff;
/// `[+0xabbe8c8]`: the pool the spawner checks: it spawns only while +0xc
/// minus +0x10 (u32 each) is more than 4.
const SPAWN_POOL: usize = 0xabb_e8c8;
/// A byte that, when set, stops cheats 7 and 10 (their wrappers' guard).
const SPAWN_BLOCKED: usize = 0x98f_78a9;
/// A vehicle's kind (a byte); cheats 7 and 10 do nothing while the
/// player's vehicle's is 12-14.
const VEHICLE_KIND: usize = 0xfa;

/// One of the game's cheat vehicles: its cheat number, its wrapper in the
/// cheat table (compared at load: it holds the hash), the model hash, and
/// whether the wrapper guards it ([`SPAWN_BLOCKED`], [`VEHICLE_KIND`]).
struct CheatVehicle {
    number: u8,
    wrapper: usize,
    hash: u64,
    guarded: bool,
}

/// The cheat vehicles, in the order of `feed::CHEAT_VEHICLES` (cheat 12,
/// `+0x30133e0`, spawns 7's model and is left out).
const VEHICLES: [CheatVehicle; 8] = [
    CheatVehicle { number: 7, wrapper: 0x301_1ce0, hash: 0x1d27_91ce_e56c_976b, guarded: true },
    CheatVehicle { number: 8, wrapper: 0x301_3300, hash: 0x3b9b_283a_5603_d341, guarded: false },
    CheatVehicle { number: 9, wrapper: 0x301_3330, hash: 0x4e86_41a5_68ee_2d15, guarded: false },
    CheatVehicle { number: 10, wrapper: 0x301_3360, hash: 0x71c4_65a1_4056_5342, guarded: true },
    CheatVehicle { number: 11, wrapper: 0x301_33b0, hash: 0xc39f_87f8_ecbd_a3fb, guarded: false },
    CheatVehicle { number: 13, wrapper: 0x301_3410, hash: 0x76e8_a9ba_e0c0_7d92, guarded: false },
    CheatVehicle { number: 14, wrapper: 0x301_3440, hash: 0x53b4_cee6_bf57_a0ac, guarded: false },
    CheatVehicle { number: 15, wrapper: 0x301_3470, hash: 0x10d3_23d5_55ac_74db, guarded: false },
];

/// `+0x2ede700()`: the player's inventory (`+0x4dd470(player id)`), or
/// null. Its vtable slot 1 gives its id (what `+0x3d5e030` passes on).
const PLAYER_INVENTORY: usize = 0x2ed_e700;
/// `+0x2ee6510(inventory id, area)`: how much cash (item [`CASH_ITEM`],
/// set at `+0x2ee6540`) the inventory holds in an area (`+0xb1ef00`).
const CASH_IN: usize = 0x2ee_6510;
/// The cash item (also what prices are paid in, `+0x2ee6090`).
const CASH_ITEM: u32 = 0x7c40_7083;
/// The areas the game's own payments read cash from (`+0x3d5e030`: the
/// first, then the second).
const CASH_AREAS: [u32; 2] = [0x96f2_de61, 0x545a_a73a];
/// `+0x1bdfa40(inventory, &transaction id, &request, &flags)`: hands a
/// reward-package request to the inventory as a transaction (`+0x1bdfab0`,
/// then `+0xdaac10`); how `+0x332fdd0` gives the player a package.
const GRANT_REWARD: usize = 0x1bd_fa40;
/// The reward request's vtable; its transaction (`+0x1ce8d10`) checks the
/// package and adds its outputs to the inventory.
const REWARD_REQUEST: usize = 0x670_ed20;
/// The request's reason, as `+0x332fdd0` passes it.
const REWARD_REASON: u32 = 0x43b7_248b;
/// `[+0xabb81f8]`: the reward packages: +0x18 the entries (0x70 bytes,
/// sorted by id at +0, the package at +8), +0x20 their count (u16), as
/// `+0x312600` reads them.
const REWARD_PACKAGES: usize = 0xabb_81f8;
/// `[+0xab3cd80]`: the transaction id a refused transaction gets.
const NO_TRANSACTION: usize = 0xab3_cd80;
/// What one click of Add cash aims at, and at most how many packages it
/// gives for it.
const CASH_TARGET: i64 = 100_000;
const CASH_MAX_GRANTS: i64 = 20;
/// God mode refills the health at most this often.
const GOD_EVERY: Duration = Duration::from_millis(250);
/// The closure capture of a god mode refill (no cheat's code).
const GOD_TICK: u32 = 0xffff_fffe;

/// Code of the game's, compared at load: what, where, the bytes (hex).
struct Check {
    what: &'static str,
    at: usize,
    hex: &'static str,
}

const CHECKS: [Check; 39] = [
    // Its first instructions, with the TLS index and the per-thread queues
    // (TLS slot 0 + 0x1400).
    Check {
        what: "task queue",
        at: RUN_IN_PHASE,
        hex: "41565657534883ec484889d78b059a2fb20665488b14255800000089ce488b04c280b808000000007505e8e55d2f0565488b042558000000488b08488b810014",
    },
    Check { what: "closure copy", at: COPY_U32, hex: "4885c974048b028901c3" },
    Check { what: "empty function", at: NOTHING, hex: "c3" },
    // The cheats' "cheat used" mark, which loads the player's ped global.
    Check {
        what: "player ped",
        at: 0x301_19a0,
        hex: "4883ec28488b058d54b4074885c074264883782000741f8b05cf1d93073b05150fef047411e8060b32008b05bc1d93078905020fef044883c428c3",
    },
    // The heal cheat's start: the player's ped, its id, the guard.
    Check {
        what: "heal cheat",
        at: 0x301_19e0,
        hex: "5657534883ec20488b354a54b4074885f6740f8b8e9c000000e832e0e20184c074084883c4205b5f5ec3",
    },
    Check { what: "heal guard", at: HEAL_GUARD, hex: "564883ec20e84681f7ff4885c0750e4885c00f95c020c84883c4205ec3488b48204889c6e80700000089c14889f0ebdf" },
    Check { what: "health refill", at: REFILL_HEALTH, hex: "4883ec2831d2e8255aedfe4885c0740c4889c14883c428e9046bcefe904883c428c3" },
    Check {
        what: "health component",
        at: HEALTH_OF,
        hex: "56534883ec284889ce8b899c00000089d380f301e867ff5e034885c00f95c108d974184885c0740f488b4020488b40684883c4285b5ec331c0ebf5488b0d2ed70f094889f2e8f6840000ebd7",
    },
    // The refill's start: it reads the component's +0x38 and +0x40.
    Check { what: "health values", at: 0x186_a7b0, hex: "41565657534883ec48c5f8297c2430c5f829742420c5fa107138c5fa1079404889cee8a91c07ff48" },
    Check { what: "set wanted level", at: SET_WANTED, hex: "4157415641554154565755534881ecd80100004889ce85d20f84f90000004885f60f84700200008b9e9c000000408aac" },
    // With the read of the level at +0x5f2c.
    Check {
        what: "raise wanted level",
        at: WANTED_UP,
        hex: "4157415641554154565755534883ec584885c90f84540100004889cf8b899c000000e85918c0024885c00f843d0100008b982c5f00004889f931d2e83040f8fd",
    },
    Check { what: "lower wanted level", at: WANTED_DOWN, hex: "4157415641554154565755534883ec584885c90f843e0100004889cf8b899c000000e8a90ec0024885c00f8427010000" },
    Check {
        what: "wanted component",
        at: WANTED_OF,
        hex: "89c82500003e003d00000600753a81e1ffff01000faf0d3163c505488b053663c50583c14a0fb70448483dffff00007417488b0d3063c505480faf81a8040000480381a0040000c331c0c3",
    },
    // The heal cheat's vehicle part: the global, the repair, the parts loop.
    Check {
        what: "vehicle repair cheat",
        at: 0x301_1a91,
        hex: "488b3d3046b6074885ff74444889f9e81b97d0fe8b8f9c000000e8f05704024885c0742c8b88c40000004885c97421488bb8c800000048c1e102488d1c894889f9e8a9cad1004883c7144883c3ec75ee",
    },
    Check { what: "vehicle repair", at: REPAIR_VEHICLE, hex: "564883ec204889ce8b899c000000e86de432034885c074084889c1e8e0911d044889f14883c4205ee973a7e403" },
    Check {
        what: "vehicle parts",
        at: VEHICLE_PARTS,
        hex: "89c82500003e003d00000400753a81e1ffff01000faf0d296db605488b052e6db60583c1120fb70448483dffff00007417488b0d286db605480faf812801000048038120010000c331c0c3",
    },
    Check { what: "part repair", at: REPAIR_PART, hex: "c5fa1009e9f7c331fc" },
    // All of it: it writes the weather types it reads back.
    Check {
        what: "next weather",
        at: NEXT_WEATHER,
        hex: "565753c5fa1005ed407d08c5fa100d294ec50331c04c8d1dc43d7d08c5f82ec80f96c031d231ff418b848310030000ffc0f735a93d7d08448b151e417d088b353c3e7d084189d18d4eff4589d0428d040131d2f7f64863c2420fb69418a40000004139d175114963d8420fb6941ba40000004139d1746041ffc031d2ffc74489c0f7f64189d039f776c331c0c5f82ec80f97c031d231ff4129c24101f24489d0f7f64189d031c04963d8420fb6941ba40000004139d1741341ffc0ffc04139f0440f44c739f076df4963d84401c131d289c8f7f64863c24489057e407d08420fb68418a4000000890503407d08420fb6841ba40000008905f83f7d085b5f5ec3",
    },
    // All of it: the clock's time it compares (+0xab5cdd0), the day step,
    // the set through its thunk.
    Check {
        what: "advance clock",
        at: ADVANCE_CLOCK,
        hex: "4156565755534883ec304489c689d789cb4c8d7424204c89f189da4189f84189f1e8ba7dea01488d0dc393b407e87e7eea014c89f189c5e8747eea0139e87d11488d0d9993b407ba01000000e87f96190289d989fa4189f0e8e3feffff904883c4305b5d5f5e415ec3",
    },
    Check { what: "set clock thunk", at: 0x301_3920, hex: "e9fb61aafe" },
    Check {
        what: "set clock",
        at: 0x1ab_9b20,
        hex: "5657534883ec50c5fc100591320a094589c14189d089ca488d742430488d0d8d320a09488d3d76320a09c5fc1106c744242000000000c5f877e8c21b4003c605",
    },
    // The spawner up to its read of the player: the model lookup, the
    // per-frame notice, the pool it checks ([`SPAWN_POOL`] at +0x5f).
    Check {
        what: "vehicle spawner",
        at: SPAWN_VEHICLE,
        hex: "564881ece0070000c5f829b424d0070000488d74242c4531c04889f2c706ffff3f00e8b9da0afd8b06f7d0a9ffff3f000f8420020000e835fcffff8b0dbf14a803e85aeedb014885c074144889c131d2e85b8a9dfd810da114a803ffff0100488b0532cbba078b480c2b481083f9050f82e10100008b54242c488d7424284889f1e88a36b1004889f1e80237b10084c00f84b6010000488b056b50b407",
    },
    Check {
        what: "model lookup",
        at: MODEL_LOOKUP,
        hex: "565755534885c9744b448b15b46461074d85d2743f4989d14889c831d249f7f24c8d1599646107486bd258428b44120c4885c0741f4a8d54120848c1e0034c8b",
    },
    // Each cheat vehicle's wrapper, all of it: its guard (7 and 10), the
    // hash it passes, its number.
    Check {
        what: "cheat vehicle 7",
        at: 0x301_1ce0,
        hex: "4883ec28803dbe5b8e06007518488b05d443b6074885c074118a80fa00000004f43c0373054883c428c348b96b976ce5ce91271de817000000b907000000baffffffff4883c428e934feffff",
    },
    Check { what: "cheat vehicle 8", at: 0x301_3300, hex: "4883ec2848b941d303563a289b3be81deaffffb908000000baffffffff4883c428e93ae8ffff" },
    Check { what: "cheat vehicle 9", at: 0x301_3330, hex: "4883ec2848b9152dee68a541864ee8ede9ffffb909000000baffffffff4883c428e90ae8ffff" },
    Check {
        what: "cheat vehicle 10",
        at: 0x301_3360,
        hex: "4883ec28803d3e458e06007518488b05542db6074885c074118a80fa00000004f43c0373054883c428c348b942535640a165c471e897e9ffffb90a000000baffffffff4883c428e9b4e7ffff",
    },
    Check { what: "cheat vehicle 11", at: 0x301_33b0, hex: "4883ec2848b9fba3bdecf8879fc3e86de9ffffb90b000000baffffffff4883c428e98ae7ffff" },
    Check { what: "cheat vehicle 13", at: 0x301_3410, hex: "4883ec2848b9927dc0e0baa9e876e80de9ffffb90d000000baffffffff4883c428e92ae7ffff" },
    Check { what: "cheat vehicle 14", at: 0x301_3440, hex: "4883ec2848b9aca057bfe6ceb453e8dde8ffffb90e000000baffffffff4883c428e9fae6ffff" },
    Check { what: "cheat vehicle 15", at: 0x301_3470, hex: "4883ec2848b9db74ac55d523d310e8ade8ffffb90f000000baffffffff4883c428e9cae6ffff" },
    // All of it: the player's ped, its id, the inventory lookup.
    Check { what: "player inventory", at: PLAYER_INVENTORY, hex: "488b053187c7074885c0740b8b889c000000e959ed5ffd31c0c3" },
    Check { what: "cash count", at: CASH_IN, hex: "564883ec2089d689ca488b0db8c6a307e8aba6fdff4889c189f24883c4205ee90c000000" },
    // Where the count jumps to: the cash item, then the item count.
    Check { what: "cash item", at: 0x2ee_6540, hex: "4189d0ba8370407ce9b389c3fd" },
    // All of it: the flags it adds (2), the refused id it gives.
    Check {
        what: "reward grant",
        at: GRANT_REWARD,
        hex: "41565657534883ec284d89ce4c89c74889d64889cbe886643f0384c074154889d9e8fa9754fe4883380074254883780800741e458a0e4889d94889f24989f84180c9024883c4285b5f5e415ee91f0000008b05e9d2f50889064883c4285b5f5e415ec3",
    },
    // Its start: the request copied, the reward request's vtable.
    Check {
        what: "reward transaction",
        at: 0x1bd_fab0,
        hex: "41574156415541545657534881ec80000000c5f82974247044884c242f4889cfc5c857f64889d6498b4008498b480d488944243848894c243d488d0d30f2b204",
    },
    // All of it: the packages' entries (+0x18, 0x70 bytes), count (+0x20).
    Check {
        what: "reward lookup",
        at: 0x31_2600,
        hex: "4885c9744c440fb741204d85c07442488b49184d89c24d89c14889c849d1e94d6bd97042391418730b49f7d14a8d4418704d01d14d89ca4d85c97fe04d6bc0704c01c14839c87409391075054883c008c331c0c3",
    },
    // How the game builds the request (inside `+0x332fdd0`): the table,
    // the vtable, the reason, the package at +0x18, the rest zero.
    Check {
        what: "reward request",
        at: 0x332_fe45,
        hex: "488b0dac8388074889c389ea488d05c8ee3d03c5f857c048c744243000000000c74424388b24b743c644243c004889442428896c2440c5fc11442444c744246400000000c5f877e86f27fefc4885c0",
    },
    // The package transaction's start: the package from the request +0x18,
    // looked up in the table.
    Check {
        what: "reward package",
        at: 0x1ce_8d10,
        hex: "4157415641554154565755534881ec98010000c5f829b42480010000488d05eddbec084889cf4d89ce4c89c689d548898424880000008b591889d9e870641e018b1085d274244889f1c5f828b424800100004881c4980100005b5d5f5e415c415d415e415fe986ce1c01488b0d77f4ec0889dae8789862fe4885c00f84f80600",
    },
];

/// The checks every cheat needs (the queue and the player).
const ALWAYS: [&str; 4] = ["task queue", "closure copy", "empty function", "player ped"];

/// The checks of each cheat besides [`ALWAYS`].
fn needs(cheat: Cheat) -> &'static [&'static str] {
    match cheat {
        Cheat::Heal => &["heal cheat", "heal guard", "health refill", "health component", "health values"],
        Cheat::ClearWanted => &["set wanted level", "wanted component", "raise wanted level"],
        Cheat::WantedUp => &["raise wanted level", "wanted component"],
        Cheat::WantedDown => &["lower wanted level", "wanted component", "raise wanted level"],
        Cheat::RepairVehicle => &["vehicle repair cheat", "vehicle repair", "vehicle parts", "part repair"],
        Cheat::NextWeather => &["next weather"],
        Cheat::SetHour(_) => &["advance clock", "set clock thunk", "set clock"],
        Cheat::SpawnVehicle(_) => &[
            "vehicle spawner",
            "model lookup",
            "cheat vehicle 7",
            "cheat vehicle 8",
            "cheat vehicle 9",
            "cheat vehicle 10",
            "cheat vehicle 11",
            "cheat vehicle 13",
            "cheat vehicle 14",
            "cheat vehicle 15",
        ],
        Cheat::AddCash => &[
            "player inventory",
            "cash count",
            "cash item",
            "reward grant",
            "reward transaction",
            "reward lookup",
            "reward request",
            "reward package",
        ],
        Cheat::GodMode(_) => &["heal cheat", "heal guard", "health refill", "health component", "health values"],
    }
}

/// `hex` as bytes.
fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

/// `n` bytes of our own process at `at`, if they can be read.
fn read(at: usize, n: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut out = vec![0u8; n];
    let mut done = 0usize;
    // SAFETY: the kernel copies at most `n` bytes into `out`, and fails
    // where there is nothing to read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), n, &mut done) };
    (ok != 0 && done == n).then_some(out)
}

/// Whether the game's code at `at` is `expected` as the loader left it:
/// its TLS-array loads (`mov r64, gs:[0x58]`) are calls to the loader's
/// thunks in memory (`victory_loader::tls`). `Err`: the first offset that
/// differs (or `None`: not readable).
fn same_code(at: usize, expected: &[u8]) -> Result<(), Option<usize>> {
    let live = read(at, expected.len()).ok_or(None)?;
    if victory_loader::title_code_matches(&live, expected) {
        return Ok(());
    }
    Err(live.iter().zip(expected).position(|(a, b)| a != b))
}

/// Whether each cheat can be made in the image at `base` (`Err`: which of
/// the game's functions differ).
fn verify(base: usize, size: usize) -> Vec<(Cheat, Result<(), String>)> {
    let mut differ: Vec<&str> = Vec::new();
    for c in &CHECKS {
        let expected = bytes(c.hex);
        let matched = c.at.checked_add(expected.len()).filter(|&end| end <= size)
            .ok_or(None)
            .and_then(|_| same_code(base + c.at, &expected));
        if let Err(at) = matched {
            let first = at.map_or("not readable".to_owned(), |o| format!("first difference at +{o:#x}"));
            tracing::info!(what = c.what, at = format_args!("{:#x}", c.at), first = %first, "title cheats: the game's code differs from the expected");
            differ.push(c.what);
        }
    }
    Cheat::ALL
        .iter()
        .map(|&cheat| {
            let bad: Vec<&str> = ALWAYS.iter().chain(needs(cheat)).copied().filter(|n| differ.contains(n)).collect();
            let allowed = if bad.is_empty() {
                Ok(())
            } else {
                Err(format!("Not offered: the game's code is not the one expected ({}; another build of the game?).", bad.join(", ")))
            };
            (cheat, allowed)
        })
        .collect()
}

/// The image the cheats act on (set at start; a test's fake one).
static BASE: AtomicUsize = AtomicUsize::new(0);

static TLS_INDEX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Enables the offline mod menu for the verified title image.
///
/// # Safety
/// The mapped title stays alive and has yet to execute its code.
pub unsafe fn start(base: usize, size: usize, tls_index: u32) -> Result<(), &'static str> {
    let allowed = verify(base, size);
    if allowed.iter().all(|(_, action)| action.is_err()) {
        return Err("unrecognized game code");
    }
    // SAFETY: the title's main image stays mapped and has not started yet.
    unsafe { victory_loader::queue_hook::install(base, size, queue_point)? };
    BASE.store(base, Relaxed);
    TLS_INDEX.store(tls_index, Relaxed);
    feed::enable(allowed);
    Ok(())
}

/// Whether this thread has the game's task queues, so that queue 4 takes
/// the closure for the game's update instead of running it now.
fn thread_has_queues() -> bool {
    let tls: usize;
    // SAFETY: reads the TEB's TLS array pointer (gs:[0x58] on x64 Windows).
    unsafe { std::arch::asm!("mov {}, qword ptr gs:[0x58]", out(reg) tls, options(nostack, readonly, preserves_flags)) };
    // The phase the game falls back to when the thread has no queue of
    // its own for the phase (`+0xab56e40[phase]`, -1: none).
    let base = BASE.load(Relaxed);
    let fallback = peek(base + PHASE_FALLBACK + PHASE as usize * 4, 4).map(|v| v as u32 as i32);
    block_has_queues(tls, TLS_INDEX.load(Relaxed), fallback)
}

/// [`thread_has_queues`] for the TLS array `tls`, the title's block being
/// `tls[index]`: the queue function (`+0x2e5b80`) reads the block through
/// the loader's thunk (`&tls[index]`, `victory_loader::tls`; the image's
/// `_tls_index` reads 0 then), asks that it is initialised (+8), and takes
/// the queue table at +0x1400 and its entry for the phase.
fn block_has_queues(tls: usize, index: u32, fallback: Option<i32>) -> bool {
    let ready = || -> Option<bool> {
        let block = peek(tls + index as usize * 8, 8)? as usize;
        let initialised = peek(block + 8, 1)? != 0;
        let queues = peek(block + 0x1400, 8)? as usize;
        let mut queue = peek(queues + PHASE as usize * 8, 8)?;
        // No queue of its own for the phase: the one the game falls back
        // to, as its queue function does.
        if queue == 0
            && let Some(other) = fallback.filter(|&f| (0..32).contains(&f))
        {
            queue = peek(queues + other as usize * 8, 8)?;
        }
        Some(initialised && queues != 0 && queue != 0)
    };
    tls != 0 && ready().unwrap_or(false)
}

/// Runs on a thread already using the game's own task queues.
extern "system" fn queue_point(_phase: i32, _closure: usize) {
    if !feed::cheats_pending() && !(GOD.load(Relaxed) && god_due()) {
        return;
    }
    // Serialize the submission across game workers. A recursive call
    // through the hook also skips while this lock is held.
    static SUBMIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_submit) = SUBMIT.try_lock() else { return };
    let _ = std::panic::catch_unwind(|| {
        if !thread_has_queues() {
            return;
        }
        let base = BASE.load(Relaxed);
        while let Some(cheat) = feed::take_cheat_request() {
            hand_to_game(base, cheat.code());
        }
        if GOD.load(Relaxed) && god_due() {
            GOD_LAST.store(millis_since_start(), Relaxed);
            hand_to_game(base, GOD_TICK);
        }
    });
}

/// Whether god mode is on (what the game's update refills for).
static GOD: AtomicBool = AtomicBool::new(false);
/// When god mode's last refill was handed to the game (ms since start).
static GOD_LAST: AtomicU64 = AtomicU64::new(0);
/// How many times god mode refilled the health, and when it last logged.
static GOD_REFILLS: AtomicU64 = AtomicU64::new(0);
static GOD_LOGGED: AtomicU64 = AtomicU64::new(0);

fn millis_since_start() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// Whether god mode's next refill is due.
fn god_due() -> bool {
    millis_since_start().saturating_sub(GOD_LAST.load(Relaxed)) >= GOD_EVERY.as_millis() as u64
}

/// God mode on or off, for the menu and the title's calls into ours.
fn god_mode_set(on: bool) {
    feed::set_god_mode(on);
}

/// A closure as the game's task queue takes it: the capture, the function
/// called with it, the capture's copy/destroy, and one more (`ret`).
#[repr(C)]
struct Closure {
    data: *const u32,
    invoke: extern "system" fn(*const u32),
    manage: usize,
    finish: usize,
}

/// Hands the capture `code` (a cheat's, or [`GOD_TICK`]) to the game's
/// task queue 4, for [`run`].
fn hand_to_game(base: usize, code: u32) {
    let closure = Closure { data: &code, invoke: run, manage: base + COPY_U32, finish: base + NOTHING };
    type RunInPhase = unsafe extern "system" fn(i32, *const Closure);
    // SAFETY: the game's queue function (its bytes compared at load), as its
    // cheat entry calls it, on one of its threads that has its queues; it
    // copies the closure and the capture (by the manager) before returning.
    unsafe {
        let run_in_phase = std::mem::transmute::<usize, RunInPhase>(base + RUN_IN_PHASE);
        run_in_phase(PHASE, &closure);
    }
}

/// The game's update runs a cheat handed to it .
extern "system" fn run(code: *const u32) {
    // SAFETY: the capture the queue copied from ours.
    let code = unsafe { code.read() };
    let base = BASE.load(Relaxed);
    if code == GOD_TICK {
        // (A panic must not unwind into the game's code.)
        let _ = std::panic::catch_unwind(|| god_tick(base));
        return;
    }
    let Some(cheat) = Cheat::from_code(code) else { return };
    // (A panic must not unwind into the game's code.)
    let done = std::panic::catch_unwind(|| apply(base, cheat)).unwrap_or_else(|_| Err("a panic in our code".to_owned()));
    match done {
        Ok(text) => {
            tracing::info!(cheat = cheat.label(), what = %text, "title cheats: made by the game");
            feed::cheat_outcome(cheat, Outcome::Applied, text);
        }
        Err(why) => {
            tracing::info!(cheat = cheat.label(), why = %why, "title cheats: not made");
            feed::cheat_outcome(cheat, Outcome::Refused, why);
        }
    }
}

type Entity = unsafe extern "system" fn(usize);
type EntityToComponent = unsafe extern "system" fn(u32) -> usize;

/// The game's function at `base + at` as `T`.
///
/// # Safety
/// `at` must be one of the functions compared at load, with that signature.
unsafe fn game<T: Copy>(base: usize, at: usize) -> T {
    // SAFETY: by the caller; `T` is a function pointer type.
    unsafe { std::mem::transmute_copy::<usize, T>(&(base + at)) }
}

/// The player's wanted level, as the game's raise and lower read it.
fn wanted_level(base: usize, ped: usize) -> Option<i32> {
    let id = peek(ped + ENTITY_ID, 4)? as u32;
    // SAFETY: the game's component lookup (compared at load), on its update.
    let component = unsafe { game::<EntityToComponent>(base, WANTED_OF)(id) };
    (component != 0).then(|| peek(component + WANTED_LEVEL, 4).map(|v| v as i32)).flatten()
}

/// The player's health and its most, from the health component.
fn health(base: usize, ped: usize) -> Option<(f32, f32)> {
    type HealthOf = unsafe extern "system" fn(usize, u8) -> usize;
    // SAFETY: the game's getter (compared at load), on its update.
    let component = unsafe { game::<HealthOf>(base, HEALTH_OF)(ped, 0) };
    if component == 0 {
        return None;
    }
    let f = |at: usize| peek(component + at, 4).map(|v| f32::from_bits(v as u32));
    Some((f(0x40)?, f(0x38)?))
}

/// Makes `cheat` in the image at `base`, on the game's update; what the
/// game did, read back.
fn apply(base: usize, cheat: Cheat) -> Result<String, String> {
    let ped = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    if ped == 0 && !matches!(cheat, Cheat::NextWeather | Cheat::SetHour(_) | Cheat::GodMode(false)) {
        return Err("No player in the world yet (the game's player pointer is empty).".to_owned());
    }
    // SAFETY (each call below): the game's own function, its bytes compared
    // at load, with the arguments its own callers pass, on the game's
    // update (task queue 4, where its cheats run).
    match cheat {
        Cheat::Heal => {
            let id = peek(ped + ENTITY_ID, 4).ok_or("the player cannot be read")? as u32;
            type Guard = unsafe extern "system" fn(u32) -> u8;
            if unsafe { game::<Guard>(base, HEAL_GUARD)(id) } & 1 != 0 {
                return Err("The game does not heal the player now (its own heal cheat stops here too: dead, or a state it keeps).".to_owned());
            }
            let before = health(base, ped);
            unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
            Ok(match (before, health(base, ped)) {
                (Some((was, _)), Some((now, most))) => format!("Health {was:.0} -> {now:.0} (most {most:.0})."),
                _ => "Refilled (the health could not be read back).".to_owned(),
            })
        }
        Cheat::ClearWanted => {
            let before = wanted_level(base, ped);
            type SetWanted = unsafe extern "system" fn(usize, i32, u8, u8, u8);
            unsafe { game::<SetWanted>(base, SET_WANTED)(ped, 0, 1, 1, 1) };
            match (before, wanted_level(base, ped)) {
                (Some(was), Some(0)) => Ok(format!("Wanted level {was} -> 0.")),
                (_, Some(now)) => Err(format!("The game kept wanted level {now} (it may clear it in a moment; look at the stars).")),
                _ => Ok("Cleared (the level could not be read back).".to_owned()),
            }
        }
        Cheat::WantedUp | Cheat::WantedDown => {
            let before = wanted_level(base, ped);
            let at = if cheat == Cheat::WantedUp { WANTED_UP } else { WANTED_DOWN };
            unsafe { game::<Entity>(base, at)(ped) };
            match (before, wanted_level(base, ped)) {
                (Some(was), Some(now)) if was != now => Ok(format!("Wanted level {was} -> {now}.")),
                (Some(was), Some(_)) => Err(format!("Wanted level stays {was} (the game's limit, or it changes over the next moments).")),
                _ => Ok("Done (the level could not be read back).".to_owned()),
            }
        }
        Cheat::RepairVehicle => {
            let vehicle = peek(base + PLAYER_VEHICLE, 8).unwrap_or(0) as usize;
            if vehicle == 0 {
                return Err("No vehicle: the game has no current vehicle for the player.".to_owned());
            }
            unsafe { game::<Entity>(base, REPAIR_VEHICLE)(vehicle) };
            let id = peek(vehicle + ENTITY_ID, 4).ok_or("the vehicle cannot be read")? as u32;
            let parts = unsafe { game::<EntityToComponent>(base, VEHICLE_PARTS)(id) };
            let count = if parts == 0 { 0 } else { peek(parts + 0xc4, 4).unwrap_or(0) as usize };
            let list = if count == 0 { 0 } else { peek(parts + 0xc8, 8).unwrap_or(0) as usize };
            if list != 0 {
                for i in 0..count {
                    unsafe { game::<Entity>(base, REPAIR_PART)(list + i * 0x14) };
                }
            }
            Ok(format!("Repaired by the game ({} parts).", if list != 0 { count } else { 0 }))
        }
        Cheat::NextWeather => {
            let types = || Some((peek(base + WEATHER_FROM, 4)?, peek(base + WEATHER_TO, 4)?));
            let before = types();
            type Step = unsafe extern "system" fn();
            unsafe { game::<Step>(base, NEXT_WEATHER)() };
            Ok(match (before, types()) {
                (Some(was), Some(now)) => format!("Weather types {}/{} -> {}/{} (blended from/to).", was.0, was.1, now.0, now.1),
                _ => "Changed (the weather could not be read back).".to_owned(),
            })
        }
        Cheat::SetHour(hour) => {
            let clock = || Some((peek(base + CLOCK_TIME, 4)? as u32, peek(base + CLOCK_TIME + 4, 4)? as u32));
            let before = clock();
            type Advance = unsafe extern "system" fn(u32, u32, u32);
            unsafe { game::<Advance>(base, ADVANCE_CLOCK)(u32::from(hour % 24), 0, 0) };
            match (before, clock()) {
                (Some(was), Some(now)) if now.0 == u32::from(hour % 24) => Ok(format!("Clock {:02}:{:02} -> {:02}:{:02}.", was.0, was.1, now.0, now.1)),
                (_, Some(now)) => Err(format!("The game kept the clock at {:02}:{:02}.", now.0, now.1)),
                _ => Ok("Set (the clock could not be read back).".to_owned()),
            }
        }
        Cheat::SpawnVehicle(i) => spawn_vehicle(base, i),
        Cheat::AddCash => add_cash(base),
        Cheat::GodMode(on) => {
            GOD.store(on, Relaxed);
            god_mode_set(on);
            if !on {
                return Ok(format!("Off ({} refills while on).", GOD_REFILLS.load(Relaxed)));
            }
            GOD_REFILLS.store(0, Relaxed);
            GOD_LAST.store(0, Relaxed);
            Ok(match health(base, ped) {
                Some((now, most)) => format!("On: the health ({now:.0} of {most:.0}) is refilled whenever it drops, at most every 250 ms."),
                None => "On (the health could not be read).".to_owned(),
            })
        }
    }
}

/// God mode's refill, on the game's update: the heal's refill when the
/// health is below its most and the heal's guard allows it.
fn god_tick(base: usize) {
    if !GOD.load(Relaxed) {
        return;
    }
    let ped = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    let Some(id) = (ped != 0).then(|| peek(ped + ENTITY_ID, 4)).flatten() else { return };
    type Guard = unsafe extern "system" fn(u32) -> u8;
    // SAFETY (both calls): the heal's guard and refill (compared at load),
    // as the heal cheat calls them, on the game's update.
    if unsafe { game::<Guard>(base, HEAL_GUARD)(id as u32) } & 1 != 0 {
        return;
    }
    let Some((was, most)) = health(base, ped) else { return };
    if was >= most {
        return;
    }
    unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
    let n = GOD_REFILLS.fetch_add(1, Relaxed) + 1;
    let now = health(base, ped).map_or(f32::NAN, |h| h.0);
    let text = format!("On: health refilled {n} times so far (the last {was:.0} -> {now:.0} of {most:.0}).");
    // The log at most every 10 s (the refills can come several a second).
    let ms = millis_since_start();
    if ms.saturating_sub(GOD_LOGGED.load(Relaxed)) >= 10_000 {
        GOD_LOGGED.store(ms, Relaxed);
        tracing::info!(refills = n, was, now, most, "title cheats: god mode refilled the player's health");
    }
    feed::cheat_outcome(Cheat::GodMode(true), Outcome::Applied, text);
}

/// The free slots of the pool the spawner checks.
fn spawn_pool_free(base: usize) -> Option<i64> {
    let pool = peek(base + SPAWN_POOL, 8)? as usize;
    Some(peek(pool + 0xc, 4)? as u32 as i64 - peek(pool + 0x10, 4)? as u32 as i64)
}

/// Names in a model's info, if any (read only for the log: what the
/// vehicle is called is not known from the code).
fn model_strings(info: usize) -> Vec<String> {
    let Some(bytes) = (info != 0).then(|| read(info, 0x600)).flatten() else { return Vec::new() };
    let mut out = Vec::new();
    for run in bytes.split(|b| *b == 0) {
        if (3..=24).contains(&run.len()) && run.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_') && run.iter().any(u8::is_ascii_alphabetic) {
            out.push(String::from_utf8_lossy(run).into_owned());
            if out.len() == 8 {
                break;
            }
        }
    }
    out
}

/// Spawns cheat vehicle `i` (in [`VEHICLES`]) with the game's spawner.
fn spawn_vehicle(base: usize, i: u8) -> Result<String, String> {
    let v = VEHICLES.get(usize::from(i)).ok_or("No such cheat vehicle.")?;
    if v.guarded {
        if peek(base + SPAWN_BLOCKED, 1).unwrap_or(0) != 0 {
            return Err(format!("The game's own cheat {} does nothing now (its guard byte is set); not spawned.", v.number));
        }
        let vehicle = peek(base + PLAYER_VEHICLE, 8).unwrap_or(0) as usize;
        let kind = if vehicle == 0 { None } else { peek(vehicle + VEHICLE_KIND, 1) };
        if let Some(kind) = kind.filter(|k| (12..=14).contains(k)) {
            return Err(format!("The game's own cheat {} does nothing while you are in this kind of vehicle (kind {kind}); not spawned.", v.number));
        }
    }
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    let mut index = NO_MODEL;
    // SAFETY: the model registry's lookup (compared at load), as the
    // spawner calls it; it writes the index into ours.
    let info = unsafe { game::<Lookup>(base, MODEL_LOOKUP)(v.hash, &mut index, 0) };
    if index & NO_MODEL == NO_MODEL {
        return Err(format!("The game has no model registered for cheat {}'s hash {:#018x} now; not spawned.", v.number, v.hash));
    }
    let before = spawn_pool_free(base);
    if before.is_some_and(|free| free <= 4) {
        return Err(format!("The game's pool is full ({} free; its spawner wants more than 4); not spawned.", before.unwrap_or(0)));
    }
    tracing::info!(
        cheat = v.number,
        wrapper = format_args!("+{:#x}", v.wrapper),
        hash = format_args!("{:#018x}", v.hash),
        model_index = index & NO_MODEL,
        info = format_args!("{info:#x}"),
        strings = ?model_strings(info),
        "title cheats: the cheat vehicle's model, before the spawn"
    );
    type Spawn = unsafe extern "system" fn(u64);
    // SAFETY: the game's spawner (compared at load) with the hash its own
    // cheat passes, on the game's update, with a player (checked above).
    unsafe { game::<Spawn>(base, SPAWN_VEHICLE)(v.hash) };
    let after = spawn_pool_free(base);
    let what = format!("cheat vehicle {} (model {:#018x}, index {})", v.number, v.hash, index & NO_MODEL);
    Ok(match (before, after) {
        (Some(was), Some(now)) if now < was => format!("Spawned {what} in front of you: the pool's free slots {was} -> {now}."),
        (Some(was), Some(_)) => format!(
            "Handed {what} to the game's spawner; no slot taken yet ({was} free). If nothing appears, the model was not loaded in time: click again."
        ),
        _ => format!("Handed {what} to the game's spawner (the pool could not be read back)."),
    })
}

/// A reward package that gives cash and nothing else: its id, how much,
/// and the area the cash goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CashPackage {
    id: u32,
    amount: i64,
    area: u32,
}

/// The game's reward packages that give only cash: one output, the cash
/// item, a positive amount, no condition or modifiers on it, and no
/// inputs, removals or requirements on the package (the lists
/// `+0x1ce8d10` goes through: +0x18 outputs of 0x30 bytes, +0x28 inputs,
/// +0x38 removals, +0x48 requirements, each with a u16 count 8 bytes on).
fn cash_packages(base: usize) -> Vec<CashPackage> {
    let Some(table) = peek(base + REWARD_PACKAGES, 8).filter(|t| *t != 0) else { return Vec::new() };
    let table = table as usize;
    let (Some(entries), Some(count)) = (peek(table + 0x18, 8), peek(table + 0x20, 2)) else { return Vec::new() };
    let Some(all) = read(entries as usize, count as usize * 0x70) else { return Vec::new() };
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let mut out = Vec::new();
    for entry in all.chunks_exact(0x70) {
        let id = u32::from_le_bytes(entry[..4].try_into().unwrap_or_default());
        let package = &entry[8..];
        if u16_at(package, 0x20) != 1 || u16_at(package, 0x30) != 0 || u16_at(package, 0x40) != 0 || u16_at(package, 0x50) != 0 {
            continue;
        }
        let outputs = u64::from_le_bytes(package[0x18..0x20].try_into().unwrap_or_default()) as usize;
        let Some(output) = (outputs != 0).then(|| read(outputs, 0x30)).flatten() else { continue };
        let word = |at: usize| u32::from_le_bytes(output[at..at + 4].try_into().unwrap_or_default());
        let amount = word(8) as i32;
        if word(0) == CASH_ITEM && amount > 0 && word(0xc) == 0 && word(0x14) == 0 {
            out.push(CashPackage { id, amount: i64::from(amount), area: word(4) });
        }
    }
    out
}

/// The package Add cash gives: the largest at most [`CASH_TARGET`], else
/// the smallest; and how many times.
fn pick_cash_package(packages: &[CashPackage]) -> Option<(CashPackage, i64)> {
    let best = packages
        .iter()
        .filter(|p| p.amount <= CASH_TARGET)
        .max_by_key(|p| (p.amount, std::cmp::Reverse(p.id)))
        .or_else(|| packages.iter().min_by_key(|p| (p.amount, p.id)))?;
    let times = ((CASH_TARGET + best.amount - 1) / best.amount).clamp(1, CASH_MAX_GRANTS);
    Some((*best, times))
}

/// `n` dollars, with thousands separators.
fn dollars(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}${out}", if n < 0 { "-" } else { "" })
}

/// A reward request as the game builds it (`+0x332fdd0`): the vtable, a
/// zero, the reason, a zero byte, the package, the rest zero (two empty
/// lists at +0x20 and +0x30).
#[repr(C)]
struct RewardRequest {
    vtable: usize,
    zero: u64,
    reason: u32,
    flag: u8,
    pad: [u8; 3],
    package: u32,
    rest: [u32; 9],
}

/// Adds cash with the game's reward transaction.
fn add_cash(base: usize) -> Result<String, String> {
    type Inventory = unsafe extern "system" fn() -> usize;
    type InventoryId = unsafe extern "system" fn(usize) -> u32;
    type CashIn = unsafe extern "system" fn(u32, u32) -> i64;
    type Grant = unsafe extern "system" fn(usize, *mut u32, *const RewardRequest, *mut u8);
    // SAFETY: the game's getter (compared at load), on its update.
    let inventory = unsafe { game::<Inventory>(base, PLAYER_INVENTORY)() };
    if inventory == 0 {
        return Err("The player has no inventory yet (the game's lookup gave none).".to_owned());
    }
    let id_fn = peek(inventory, 8).and_then(|vtable| peek(vtable as usize + 8, 8)).filter(|f| *f != 0).ok_or("The player's inventory cannot be read.")?;
    // SAFETY: the inventory's vtable slot 1, its id, as the game's own
    // payments call it (`+0x3d5e030`), on its update.
    let inventory_id = unsafe { std::mem::transmute::<usize, InventoryId>(id_fn as usize)(inventory) };
    let Some((package, times)) = pick_cash_package(&cash_packages(base)) else {
        return Err("No reward package of the game's gives cash only (or the table could not be read); nothing given.".to_owned());
    };
    let mut areas = CASH_AREAS.to_vec();
    if package.area != 0 && !areas.contains(&package.area) {
        areas.push(package.area);
    }
    // SAFETY: the game's cash count (compared at load) for the inventory's
    // id, as its payments read it, on its update.
    let cash = || areas.iter().map(|area| unsafe { game::<CashIn>(base, CASH_IN)(inventory_id, *area) }).sum::<i64>();
    let before = cash();
    let refused_id = peek(base + NO_TRANSACTION, 4).map(|v| v as u32);
    let request = RewardRequest {
        vtable: base + REWARD_REQUEST,
        zero: 0,
        reason: REWARD_REASON,
        flag: 0,
        pad: [0; 3],
        package: package.id,
        rest: [0; 9],
    };
    let mut taken = 0;
    for _ in 0..times {
        let mut transaction = 0u32;
        let mut flags = 0u8;
        // SAFETY: the game's grant (compared at load), with a request laid
        // out as its own (`+0x332fdd0`), on its update; it copies the
        // request and writes the transaction id into ours.
        unsafe { game::<Grant>(base, GRANT_REWARD)(inventory, &mut transaction, &request, &mut flags) };
        if Some(transaction) != refused_id {
            taken += 1;
        }
    }
    let after = cash();
    let what = format!("{taken} of {times} x the game's cash reward {:#010x} ({} each, area {:#010x})", package.id, dollars(package.amount), package.area);
    tracing::info!(
        before,
        after,
        package = format_args!("{:#010x}", package.id),
        amount = package.amount,
        times,
        taken,
        inventory_id = format_args!("{inventory_id:#x}"),
        "title cheats: cash asked of the game's reward transactions"
    );
    match (taken, after - before) {
        (0, _) => Err(format!("The game refused every transaction ({what}); cash stays {}.", dollars(before))),
        (_, 0) => Ok(format!("The game took {what}; cash reads {} still: it should show after the game's next update.", dollars(before))),
        (_, gained) => Ok(format!("Cash {} -> {} (+{}): {what}.", dollars(before), dollars(after), dollars(gained))),
    }
}
