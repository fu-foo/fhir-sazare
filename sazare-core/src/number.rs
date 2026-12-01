//! A number search value's bounds, computed exactly.
//!
//! search.html: "[parameter]=100 — Values that equal 100, to 3 significant
//! figures precision, so this is actually searching for values in the range
//! [99.5 ... 100.5)". The bounds are the decimal value ± half a unit of its
//! last digit, and `ap` widens them to 10% of the value. Computed in floating
//! point, they move off the decimals they stand for (0.8 + 0.05 is
//! 0.8500000000000001, so `eq0.8` found 0.85); here they are computed in
//! decimal and only then rounded to the nearest `f64`, as each stored value
//! is: a stored value and a bound written alike compare alike.

/// A decimal `m × 10^e`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dec {
    m: i128,
    e: i32,
}

impl Dec {
    /// `100`, `-2.50`, `1.00e2`, `8e-1`: the digits as written (`2.50` keeps
    /// its trailing zero, so its exponent is -2).
    fn parse(text: &str) -> Option<Dec> {
        let lower = text.trim().to_ascii_lowercase();
        let (mantissa, exp) = match lower.split_once('e') {
            Some((m, e)) => (m, e.parse::<i32>().ok()?),
            None => (lower.as_str(), 0),
        };
        let (neg, digits) = match mantissa.strip_prefix('-') {
            Some(d) => (true, d),
            None => (false, mantissa.strip_prefix('+').unwrap_or(mantissa)),
        };
        let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
        if int.is_empty() && frac.is_empty() || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut m: i128 = 0;
        for b in int.bytes().chain(frac.bytes()) {
            m = m.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
        }
        let e = exp.checked_sub(i32::try_from(frac.len()).ok()?)?;
        Some(Dec { m: if neg { -m } else { m }, e })
    }

    /// Both at the smaller exponent.
    fn aligned(self, other: Dec) -> Option<(i128, i128, i32)> {
        let e = self.e.min(other.e);
        let scale = |d: Dec| -> Option<i128> { d.m.checked_mul(10i128.checked_pow(u32::try_from(d.e - e).ok()?)?) };
        Some((scale(self)?, scale(other)?, e))
    }

    fn add(self, other: Dec) -> Option<Dec> {
        let (a, b, e) = self.aligned(other)?;
        Some(Dec { m: a.checked_add(b)?, e })
    }

    fn neg(self) -> Dec {
        Dec { m: -self.m, e: self.e }
    }

    fn abs_ge(self, other: Dec) -> Option<bool> {
        let (a, b, _) = self.aligned(other)?;
        Some(a.abs() >= b.abs())
    }

    /// The nearest `f64` (Rust's parse rounds correctly).
    fn to_f64(self) -> f64 {
        format!("{}e{}", self.m, self.e).parse().unwrap_or(f64::NAN)
    }
}

/// A number search value: the value, its implied range `[lo, hi)`, and the
/// range `ap` takes `[ap_lo, ap_hi]`, each the nearest `f64` to the exact
/// decimal bound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberBounds {
    pub value: f64,
    pub lo: f64,
    pub hi: f64,
    pub ap_lo: f64,
    pub ap_hi: f64,
}

/// The bounds of a number search value; `None` if it isn't a finite number.
pub fn number_bounds(text: &str) -> Option<NumberBounds> {
    let value: f64 = text.trim().parse().ok().filter(|v: &f64| v.is_finite())?;
    let exact = Dec::parse(text).and_then(|d| {
        let half = Dec { m: 5, e: d.e.checked_sub(1)? };
        let tenth = Dec { m: d.m.abs(), e: d.e.checked_sub(1)? };
        let widen = if tenth.abs_ge(half)? { tenth } else { half };
        Some((d.add(half.neg())?, d.add(half)?, d.add(widen.neg())?, d.add(widen)?))
    });
    let (mut lo, mut hi, ap_lo, ap_hi) = match exact {
        Some((lo, hi, ap_lo, ap_hi)) => (lo.to_f64(), hi.to_f64(), ap_lo.to_f64(), ap_hi.to_f64()),
        // Beyond i128 (39 digits): in floating point.
        None => {
            let lower = text.trim().to_ascii_lowercase();
            let (mantissa, exp) = match lower.split_once('e') {
                Some((m, e)) => (m.to_string(), e.parse::<i32>().ok()?),
                None => (lower.clone(), 0),
            };
            let decimals = mantissa.split_once('.').map_or(0, |(_, f)| f.len() as i32);
            let half = 0.5 * 10f64.powi(exp - decimals);
            let widen = (value.abs() * 0.1).max(half);
            (value - half, value + half, value - widen, value + widen)
        }
    };
    // Where floats are sparser than the half unit (beyond 2^53), `[lo, hi)`
    // can round to an empty range around the value itself: widen it to the
    // value's own float, or `value-quantity=123456789012345678901234567890`
    // finds nothing.
    if hi <= value {
        hi = next_up(value);
    }
    if lo > value {
        lo = value;
    }
    Some(NumberBounds { value, lo, hi, ap_lo, ap_hi })
}

fn next_up(v: f64) -> f64 {
    if v >= 0.0 { f64::from_bits(v.to_bits() + 1) } else { -f64::from_bits((-v).to_bits() - 1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// search.html's examples, and bounds that floating point moved: a stored
    /// 0.85 is outside `eq0.8` ([0.75, 0.85)), a stored 5.35 inside `eq5.4`.
    #[test]
    fn bounds_are_the_decimals_they_stand_for() {
        let b = |t| number_bounds(t).unwrap();
        assert_eq!((b("100").lo, b("100").hi), (99.5, 100.5));
        assert_eq!((b("100.00").lo, b("100.00").hi), (99.995, 100.005));
        assert_eq!((b("1e2").lo, b("1e2").hi), (50.0, 150.0));
        assert_eq!((b("1.00e2").lo, b("1.00e2").hi), (99.5, 100.5));
        assert_eq!((b("-2.50").lo, b("-2.50").hi), (-2.505, -2.495));
        let stored = |t: &str| t.parse::<f64>().unwrap();
        assert!(stored("0.85") >= b("0.8").hi, "0.85 is outside [0.75, 0.85)");
        assert!(stored("0.75") >= b("0.8").lo);
        assert!(stored("5.35") >= b("5.4").lo, "5.35 is inside [5.35, 5.45)");
        assert!(stored("5.45") >= b("5.4").hi);
        // ap: 10% of the value, or the implied range when wider.
        assert_eq!((b("100").ap_lo, b("100").ap_hi), (90.0, 110.0));
        assert_eq!((b("0").ap_lo, b("0").ap_hi), (-0.5, 0.5));
        assert_eq!((b("5.4").ap_lo, b("5.4").ap_hi), (4.86, 5.94));
        // Beyond 2^53 the range still holds the value.
        let big = b("123456789012345678901234567890");
        assert!(big.lo <= big.value && big.value < big.hi);
        let huge = b("1234567890123456789012345678901234567890123");
        assert!(huge.lo <= huge.value && huge.value < huge.hi);
        for bad in ["", "-", ".", "1e", "abc", "NaN", "inf", "1.2.3"] {
            assert!(number_bounds(bad).is_none(), "{bad}");
        }
    }
}
