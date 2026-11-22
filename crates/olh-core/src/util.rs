//! Small numeric helpers shared by the control and audio sides.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Anything at or below this level is treated as silence (`-inf`).
pub const MIN_DB: f32 = -90.0;
/// Bottom of a chain's gain controls. At or below this the chain is silent.
pub const GAIN_MIN_DB: f32 = -60.0;
/// Top of a chain's gain controls.
pub const GAIN_MAX_DB: f32 = 24.0;

/// Convert decibels to a linear gain factor. Values at or below [`MIN_DB`] map to 0.
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    if db <= MIN_DB {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

/// Convert a linear gain factor to decibels, clamped at [`MIN_DB`].
#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        MIN_DB
    } else {
        (20.0 * gain.log10()).max(MIN_DB)
    }
}

/// Break points of the gain law: `(position, dB)`.
///
/// Unity sits in the middle of the travel with the finest resolution either
/// side of it, where trimming happens; the ends get there faster. The very
/// bottom is silence.
const GAIN_LAW: [(f32, f32); 6] = [
    (0.0, GAIN_MIN_DB),
    (0.1, -36.0),
    (0.25, -12.0),
    (0.5, 0.0),
    (0.75, 12.0),
    (1.0, GAIN_MAX_DB),
];

/// Bring a requested chain gain into range. Anything that is not a number
/// is silence.
pub fn clamp_gain_db(db: f32) -> f32 {
    if db.is_finite() {
        db.clamp(GAIN_MIN_DB, GAIN_MAX_DB)
    } else {
        GAIN_MIN_DB
    }
}

/// Linear factor of a chain gain: silent at the bottom of its range.
#[inline]
pub fn chain_gain(db: f32) -> f32 {
    if db > GAIN_MIN_DB {
        10.0_f32.powf(db.min(GAIN_MAX_DB) / 20.0)
    } else {
        0.0
    }
}

/// Map the position of a gain control (0..=1) to decibels.
pub fn position_to_gain_db(pos: f32) -> f32 {
    // NaN fails every comparison below and would come out as full gain:
    // the bottom of the travel instead.
    if pos.is_nan() {
        return GAIN_LAW[0].1;
    }
    let pos = pos.clamp(0.0, 1.0);
    for pair in GAIN_LAW.windows(2) {
        let (p0, d0) = pair[0];
        let (p1, d1) = pair[1];
        if pos <= p1 {
            let t = (pos - p0) / (p1 - p0);
            return d0 + t * (d1 - d0);
        }
    }
    GAIN_MAX_DB
}

/// Inverse of [`position_to_gain_db`].
pub fn gain_db_to_position(db: f32) -> f32 {
    let db = clamp_gain_db(db);
    for pair in GAIN_LAW.windows(2) {
        let (p0, d0) = pair[0];
        let (p1, d1) = pair[1];
        if db <= d1 {
            let t = (db - d0) / (d1 - d0);
            return p0 + t * (p1 - p0);
        }
    }
    1.0
}

/// An `f32` that can be shared between the control and audio threads.
#[derive(Debug, Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    #[inline]
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Replace the value, returning the previous one.
    #[inline]
    pub fn swap(&self, value: f32) -> f32 {
        f32::from_bits(self.0.swap(value.to_bits(), Ordering::Relaxed))
    }

    /// Raise the stored value to `value` if it is larger. Only the audio
    /// thread writes peaks, so a plain load/store is sufficient: the worst
    /// case of racing with a reader's `swap(0.0)` is one block's peak being
    /// reported in the following meter frame.
    #[inline]
    pub fn raise(&self, value: f32) {
        if value > self.get() {
            self.set(value);
        }
    }
}

/// An `f64` that can be shared between the control and audio threads.
#[derive(Debug, Default)]
pub struct AtomicF64(AtomicU64);

impl AtomicF64 {
    pub fn new(value: f64) -> Self {
        Self(AtomicU64::new(value.to_bits()))
    }

    #[inline]
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn set(&self, value: f64) {
        self.0.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Set a value and return the one it replaces, in one step.
    #[inline]
    pub fn swap(&self, value: f64) -> f64 {
        f64::from_bits(self.0.swap(value.to_bits(), Ordering::Relaxed))
    }
}

/// RAII guard that disables denormal arithmetic on the current thread.
///
/// Reverb and filter tails decay into denormal range, where many CPUs take a
/// slow microcode path that can multiply the cost of a block. Every audio
/// callback should hold one of these for its duration.
pub struct NoDenormals {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    saved: u64,
}

impl NoDenormals {
    #[inline]
    pub fn enter() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            // MXCSR: FTZ (bit 15) | DAZ (bit 6)
            let saved = unsafe { arch::get_mxcsr() };
            unsafe { arch::set_mxcsr(saved | 0x8040) };
            Self {
                saved: saved as u64,
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            // FPCR: FZ (bit 24)
            let saved = unsafe { arch::get_fpcr() };
            unsafe { arch::set_fpcr(saved | (1 << 24)) };
            Self { saved }
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            Self {}
        }
    }
}

impl Drop for NoDenormals {
    #[inline]
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            arch::set_mxcsr(self.saved as u32)
        };
        #[cfg(target_arch = "aarch64")]
        unsafe {
            arch::set_fpcr(self.saved)
        };
    }
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use std::arch::asm;

    #[inline]
    pub unsafe fn get_mxcsr() -> u32 {
        let mut value: u32 = 0;
        asm!("stmxcsr [{}]", in(reg) &mut value, options(nostack, preserves_flags));
        value
    }

    #[inline]
    pub unsafe fn set_mxcsr(value: u32) {
        asm!("ldmxcsr [{}]", in(reg) &value, options(nostack, readonly, preserves_flags));
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use std::arch::asm;

    #[inline]
    pub unsafe fn get_fpcr() -> u64 {
        let value: u64;
        asm!("mrs {}, fpcr", out(reg) value, options(nomem, nostack, preserves_flags));
        value
    }

    #[inline]
    pub unsafe fn set_fpcr(value: u64) {
        asm!("msr fpcr, {}", in(reg) value, options(nomem, nostack, preserves_flags));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_round_trip() {
        for db in [-60.0, -20.0, -6.0, 0.0, 6.0, 10.0] {
            let back = gain_to_db(db_to_gain(db));
            assert!((back - db).abs() < 1e-3, "{db} -> {back}");
        }
        assert_eq!(db_to_gain(MIN_DB), 0.0);
        assert_eq!(db_to_gain(-200.0), 0.0);
        assert_eq!(gain_to_db(0.0), MIN_DB);
    }

    #[test]
    fn the_gain_law_has_unity_in_the_middle() {
        assert!(position_to_gain_db(0.5).abs() < 1e-5);
        assert_eq!(position_to_gain_db(0.0), GAIN_MIN_DB);
        assert_eq!(position_to_gain_db(1.0), GAIN_MAX_DB);
        // Out of range positions are the ends.
        assert_eq!(position_to_gain_db(-1.0), GAIN_MIN_DB);
        assert_eq!(position_to_gain_db(2.0), GAIN_MAX_DB);
        for i in 0..=100 {
            let pos = i as f32 / 100.0;
            let back = gain_db_to_position(position_to_gain_db(pos));
            assert!((back - pos).abs() < 1e-4, "{pos} -> {back}");
        }
        // The same travel either side of unity is the same number of dB.
        let up = position_to_gain_db(0.6);
        let down = position_to_gain_db(0.4);
        assert!((up + down).abs() < 1e-4, "{up} and {down}");
        // And it never goes backwards.
        let mut last = f32::MIN;
        for i in 0..=200 {
            let db = position_to_gain_db(i as f32 / 200.0);
            assert!(db >= last);
            last = db;
        }
    }

    #[test]
    fn the_bottom_of_a_gain_is_silence() {
        assert_eq!(chain_gain(GAIN_MIN_DB), 0.0);
        assert_eq!(chain_gain(-200.0), 0.0);
        assert!((chain_gain(0.0) - 1.0).abs() < 1e-6);
        assert!((chain_gain(-6.0) - 0.501).abs() < 1e-3);
        // Nothing above the top of the range.
        assert_eq!(chain_gain(60.0), chain_gain(GAIN_MAX_DB));
        assert_eq!(clamp_gain_db(f32::NAN), GAIN_MIN_DB);
        assert_eq!(clamp_gain_db(f32::INFINITY), GAIN_MIN_DB);
        assert_eq!(clamp_gain_db(99.0), GAIN_MAX_DB);
        assert_eq!(clamp_gain_db(-3.0), -3.0);
    }

    #[test]
    fn denormals_are_flushed() {
        let _guard = NoDenormals::enter();
        let tiny = std::hint::black_box(f32::MIN_POSITIVE);
        let result = std::hint::black_box(tiny * 0.25);
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        assert_eq!(result, 0.0);
        let _ = result;
    }
}
