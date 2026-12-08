//! The clock that counts the dots after the AI's "working" line.

/// The clock wraps here (seconds): a whole number of one-two-three dot rounds, so the count
/// does not skip at the wrap.
pub const CYCLE_SECS: f32 = 2.7;
