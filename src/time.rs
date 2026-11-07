//! Time units.
//!
//! The reference passes milliseconds on the timestamp-insertion path and
//! seconds almost everywhere else, in the same variable. These newtypes keep
//! the two apart at the call site.

/// A duration or position in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Millis(f64);

/// A duration or position in seconds.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Secs(f64);

impl Millis {
    pub const ZERO: Self = Self(0.0);

    pub fn new(value: f64) -> Self {
        Self(value)
    }

    /// The underlying value in milliseconds.
    pub fn as_f64(self) -> f64 {
        self.0
    }

    pub fn as_secs(self) -> Secs {
        Secs(self.0 / 1000.0)
    }

    /// Add two offsets, rejecting a non-finite result.
    pub fn checked_add(self, other: Self) -> Option<Self> {
        let value = self.0 + other.0;
        value.is_finite().then_some(Self(value))
    }

    pub fn is_negative(self) -> bool {
        self.0 < 0.0
    }
}

impl Secs {
    pub fn new(value: f64) -> Self {
        Self(value)
    }

    pub fn as_f64(self) -> f64 {
        self.0
    }

    pub fn as_millis(self) -> Millis {
        Millis(self.0 * 1000.0)
    }
}

impl Millis {
    /// Render as `MM:SS.mmm`, adding an hour field when needed.
    ///
    /// This is the session's human clock, not a timestamp style: it always
    /// shows milliseconds so position updates are unambiguous.
    pub fn format_clock(self) -> String {
        let total_millis = self.0.max(0.0).round() as u64;
        let millis = total_millis % 1000;
        let total_seconds = total_millis / 1000;
        let seconds = total_seconds % 60;
        let minutes = (total_seconds / 60) % 60;
        let hours = total_seconds / 3600;
        if hours > 0 {
            format!("{hours}:{minutes:02}:{seconds:02}.{millis:03}")
        } else {
            format!("{minutes:02}:{seconds:02}.{millis:03}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_session_clock_with_milliseconds() {
        assert_eq!(Millis::ZERO.format_clock(), "00:00.000");
        assert_eq!(Millis::new(3_500.0).format_clock(), "00:03.500");
        assert_eq!(Millis::new(62_003.0).format_clock(), "01:02.003");
        assert_eq!(Millis::new(3_723_456.0).format_clock(), "1:02:03.456");
        assert_eq!(Millis::new(36_000_000.0).format_clock(), "10:00:00.000");
    }

    #[test]
    fn clock_rounds_to_the_nearest_millisecond_and_hides_negative_values() {
        assert_eq!(Millis::new(999.6).format_clock(), "00:01.000");
        assert_eq!(Millis::new(-20.0).format_clock(), "00:00.000");
    }

    #[test]
    fn converts_between_seconds_and_milliseconds() {
        assert_eq!(Secs::new(1.5).as_millis().as_f64(), 1_500.0);
        assert_eq!(Millis::new(1_500.0).as_secs().as_f64(), 1.5);
    }
}
