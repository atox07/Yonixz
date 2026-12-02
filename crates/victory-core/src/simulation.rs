//! Shared value for the title's maximum simulation step and the live menu.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

pub const MAX_STEP_ENV: &str = "VICTORY_SIM_MAX_STEP_MS";
const ORIGINAL: f32 = 1.0 / 15.0;

static MAX_STEP: OnceLock<&'static AtomicU32> = OnceLock::new();

/// 0 restores the exact original float. Other values are menu steps in ms.
pub fn step_seconds(ms: u32) -> Option<f32> {
    match ms {
        0 => Some(ORIGINAL),
        70..=125 if ms.is_multiple_of(5) => Some(ms as f32 / 1_000.0),
        _ => None,
    }
}

/// Called by the loader once the title has been redirected to this value.
pub fn register_max_step(slot: &'static AtomicU32) {
    let _ = MAX_STEP.set(slot);
}

pub fn available() -> bool {
    MAX_STEP.get().is_some()
}

pub fn set_max_step(ms: u32) {
    if let (Some(slot), Some(seconds)) = (MAX_STEP.get(), step_seconds(ms)) {
        slot.store(seconds.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_values_keep_the_stock_bits_and_reject_out_of_range_values() {
        assert_eq!(step_seconds(0).map(f32::to_bits), Some(0x3d888889));
        assert_eq!(step_seconds(80), Some(0.080));
        assert_eq!(step_seconds(125), Some(0.125));
        for ms in [65, 66, 77, 130, 1_000] {
            assert_eq!(step_seconds(ms), None);
        }
    }
}
