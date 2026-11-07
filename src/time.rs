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
    pub fn as_f64(self) -> f64 {
        self.0
    }
}
