//! 64-bit fixed-point Q32.32 numbers
//!
//! Used for deterministic boundaries and canonical quantized fields. All operations handle
//! overflow and rounding explicitly; multiplication and division round half away from zero.

use core::fmt;

use crate::MathError;

const FRAC_BITS: u32 = 32;
const ONE_RAW: i64 = 1i64 << FRAC_BITS;
const I64_MIN_F: f64 = -9_223_372_036_854_775_808.0;
const I64_MAX_EXCLUSIVE_F: f64 = 9_223_372_036_854_775_808.0;

/// Signed 64-bit fixed-point number in Q32.32 format.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Fixed64(i64);

impl Fixed64 {
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(ONE_RAW);
    pub const MIN: Self = Self(i64::MIN);
    pub const MAX: Self = Self(i64::MAX);

    #[inline]
    pub const fn from_raw(raw: i64) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> i64 {
        self.0
    }

    /// Construct from an integer; returns `None` when out of range.
    #[inline]
    pub fn from_int(value: i64) -> Option<Self> {
        value.checked_mul(ONE_RAW).map(Self)
    }

    /// Construct from f64 with round-half-away-from-zero; non-finite or overflowing input returns an error.
    pub fn from_f64(value: f64) -> Result<Self, MathError> {
        if !value.is_finite() {
            return Err(MathError::NonFinite);
        }
        let scaled = value * (ONE_RAW as f64);
        if !scaled.is_finite() {
            return Err(MathError::Overflow);
        }
        let rounded = scaled.round();
        if !(I64_MIN_F..I64_MAX_EXCLUSIVE_F).contains(&rounded) {
            return Err(MathError::Overflow);
        }
        Ok(Self(rounded as i64))
    }

    #[inline]
    pub fn to_f64(self) -> f64 {
        self.0 as f64 / ONE_RAW as f64
    }

    #[inline]
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.0.checked_add(rhs.0).map(Self)
    }

    #[inline]
    pub fn checked_sub(self, rhs: Self) -> Option<Self> {
        self.0.checked_sub(rhs.0).map(Self)
    }

    #[inline]
    pub fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    #[inline]
    pub fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    #[inline]
    pub fn checked_neg(self) -> Option<Self> {
        self.0.checked_neg().map(Self)
    }

    #[inline]
    pub fn checked_abs(self) -> Option<Self> {
        self.0.checked_abs().map(Self)
    }

    /// Fixed-point multiply; rounds half away from zero to Q32.32 and returns `None` on overflow.
    pub fn checked_mul(self, rhs: Self) -> Option<Self> {
        let product = self.0 as i128 * rhs.0 as i128;
        let shifted = round_shift_away_from_zero(product, FRAC_BITS);
        i64::try_from(shifted).ok().map(Self)
    }

    /// Fixed-point divide; returns `None` on division by zero or overflow and rounds half away from zero.
    pub fn checked_div(self, rhs: Self) -> Option<Self> {
        if rhs.0 == 0 {
            return None;
        }
        let numer = (self.0 as i128) << FRAC_BITS;
        let denom = rhs.0 as i128;
        let negative = (numer < 0) != (denom < 0);
        let abs_n = numer.unsigned_abs();
        let abs_d = denom.unsigned_abs();
        let rounded = (abs_n + abs_d / 2) / abs_d;
        let signed = if negative {
            -(rounded as i128)
        } else {
            rounded as i128
        };
        i64::try_from(signed).ok().map(Self)
    }

    #[inline]
    pub fn saturating_mul(self, rhs: Self) -> Self {
        let product = self.0 as i128 * rhs.0 as i128;
        let shifted = round_shift_away_from_zero(product, FRAC_BITS);
        Self(clamp_i128(shifted))
    }

    #[inline]
    pub fn saturating_div(self, rhs: Self) -> Self {
        if rhs.0 == 0 {
            return if self.0 >= 0 { Self::MAX } else { Self::MIN };
        }
        match self.checked_div(rhs) {
            Some(value) => value,
            None => {
                let negative = (self.0 < 0) != (rhs.0 < 0);
                if negative { Self::MIN } else { Self::MAX }
            }
        }
    }

    #[inline]
    pub fn is_positive(self) -> bool {
        self.0 > 0
    }

    #[inline]
    pub fn is_negative(self) -> bool {
        self.0 < 0
    }
}

fn round_shift_away_from_zero(value: i128, shift: u32) -> i128 {
    debug_assert!(shift > 0);
    let negative = value < 0;
    let abs = value.unsigned_abs();
    let half = 1u128 << (shift - 1);
    let rounded = (abs + half) >> shift;
    let signed = rounded as i128;
    if negative { -signed } else { signed }
}

fn clamp_i128(value: i128) -> i64 {
    if value > i64::MAX as i128 {
        i64::MAX
    } else if value < i64::MIN as i128 {
        i64::MIN
    } else {
        value as i64
    }
}

impl fmt::Display for Fixed64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_and_rounding() {
        let one_point_five = Fixed64::from_f64(1.5).unwrap();
        assert_eq!(one_point_five.raw(), 6_442_450_944);
        assert_eq!(one_point_five.to_f64(), 1.5);
        let third = Fixed64::ONE
            .checked_div(Fixed64::from_int(3).unwrap())
            .unwrap();
        assert_eq!(third.raw(), 1_431_655_765);
        let two_thirds = Fixed64::from_int(2)
            .unwrap()
            .checked_div(Fixed64::from_int(3).unwrap())
            .unwrap();
        assert_eq!(two_thirds.raw(), 2_863_311_531);
        assert_eq!(Fixed64::from_f64(f64::NAN), Err(MathError::NonFinite));
        assert_eq!(Fixed64::from_f64(1.0e30), Err(MathError::Overflow));
    }

    #[test]
    fn arithmetic_and_overflow() {
        let a = Fixed64::from_f64(1.5).unwrap();
        let b = Fixed64::from_int(2).unwrap();
        assert_eq!(a.checked_mul(b), Some(Fixed64::from_int(3).unwrap()));
        assert_eq!(Fixed64::MAX.checked_add(Fixed64::ONE), None);
        assert_eq!(Fixed64::MAX.saturating_add(Fixed64::ONE), Fixed64::MAX);
        assert_eq!(Fixed64::ONE.checked_div(Fixed64::ZERO), None);
        assert_eq!(Fixed64::ONE.saturating_div(Fixed64::ZERO), Fixed64::MAX);
        assert_eq!(Fixed64::from_f64(-1.5).unwrap().raw(), -6_442_450_944);
        let neg_third = Fixed64::from_int(-1)
            .unwrap()
            .checked_div(Fixed64::from_int(3).unwrap())
            .unwrap();
        assert_eq!(neg_third.raw(), -1_431_655_765);
    }
}
