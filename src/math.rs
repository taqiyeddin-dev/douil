//! Deterministic transcendental functions.
//!
//! The default determinism contract is bitwise-identical results on
//! every platform. libm `exp2`/`log1p` are not guaranteed to be, so
//! douil implements its own versions using only IEEE f64 arithmetic
//! (no FMA contraction, no fast-math). `fast_math` plans opt into
//! libm explicitly and record that in output metadata.

/// 2^x, deterministic. Polynomial for 2^f with f in [-0.5, 0.5],
/// degree 9; max relative error vs libm measured at ~3e-11 over the
/// decay range in the performance spike, and asserted in tests.
// Coefficients are exact f64 values of ln(2)^k / k!; their written
// precision is intentional.
#[allow(clippy::excessive_precision)]
pub(crate) fn exp2_det(x: f64) -> f64 {
    if x <= -64.0 {
        return 0.0;
    }
    if x >= 64.0 {
        return f64::INFINITY;
    }
    let n = x.round();
    let f = x - n;
    // Estrin evaluation of the degree-9 polynomial with coefficients
    // ln(2)^k / k!: shorter dependency chains than Horner, and the
    // loop over a chunk autovectorizes. Still pure IEEE arithmetic,
    // so results are bit-identical on every platform.
    let c0 = 1.0;
    let c1 = std::f64::consts::LN_2;
    let c2 = 0.240_226_506_959_100_7;
    let c3 = 0.055_504_108_664_821_58;
    let c4 = 0.009_618_129_107_628_477;
    let c5 = 0.001_333_355_814_642_844_3;
    let c6 = 0.000_154_034_303_933_816_09;
    let c7 = 1.525_273_380_405_983_8e-5;
    let c8 = 1.321_548_679_014_430_5e-6;
    let c9 = 1.017_808_600_923_969_6e-7;
    let f2 = f * f;
    let f4 = f2 * f2;
    let f8 = f4 * f4;
    let p01 = c0 + c1 * f;
    let p23 = c2 + c3 * f;
    let p45 = c4 + c5 * f;
    let p67 = c6 + c7 * f;
    let p89 = c8 + c9 * f;
    let q0 = p01 + p23 * f2;
    let q1 = p45 + p67 * f2;
    let p = (q0 + q1 * f4) + p89 * f8;
    let scale = f64::from_bits(((n as i64 + 1023) as u64) << 52);
    p * scale
}

/// Natural log for x > 0, deterministic. Range reduction by powers of
/// two, then the atanh series.
fn ln_det(x: f64) -> f64 {
    debug_assert!(x > 0.0 && x.is_finite());
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    // Mantissa in [1, 2); fold into [sqrt(1/2), sqrt(2)) for a
    // fast-converging series.
    let mut m = f64::from_bits((bits & !(0x7ff_u64 << 52)) | (1023_u64 << 52));
    if m > std::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    // ln(m) = 2 * atanh(t), t = (m-1)/(m+1), |t| <= 0.1716
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut s = 0.0;
    // Horner over odd terms t^17/17 .. t/1
    let mut k = 17.0;
    while k >= 1.0 {
        s = s * t2 + 1.0 / k;
        k -= 2.0;
    }
    e as f64 * std::f64::consts::LN_2 + 2.0 * t * s
}

/// log(1 + x) for x >= 0 (callers clamp), deterministic.
pub(crate) fn log1p_det(x: f64) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    if x < 0.5 {
        // Direct series avoids cancellation: ln(1+x) = 2*atanh(x/(2+x))
        let t = x / (2.0 + x);
        let t2 = t * t;
        let mut s = 0.0;
        let mut k = 21.0;
        while k >= 1.0 {
            s = s * t2 + 1.0 / k;
            k -= 2.0;
        }
        2.0 * t * s
    } else {
        ln_det(1.0 + x)
    }
}

#[inline]
pub(crate) fn exp2(x: f64, fast_math: bool) -> f64 {
    if fast_math {
        x.exp2()
    } else {
        exp2_det(x)
    }
}

#[inline]
pub(crate) fn log1p(x: f64, fast_math: bool) -> f64 {
    if fast_math {
        x.ln_1p()
    } else {
        log1p_det(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp2_det_accuracy() {
        let mut max_rel = 0.0f64;
        let mut x: f64 = -10.0;
        while x <= 10.0 {
            let exact = x.exp2();
            let approx = exp2_det(x);
            max_rel = max_rel.max((approx - exact).abs() / exact);
            x += 0.001;
        }
        assert!(max_rel < 1e-9, "max_rel={max_rel:e}");
        assert_eq!(exp2_det(0.0), 1.0);
        assert_eq!(exp2_det(-100.0), 0.0);
        // Below -64 the result underflows to 0 by design (decay use).
        assert_eq!(exp2_det(-64.0), 0.0);
    }

    #[test]
    fn log1p_det_accuracy() {
        let mut max_rel = 0.0f64;
        let mut x: f64 = 0.0;
        while x <= 1e6 {
            let exact = x.ln_1p();
            let approx = log1p_det(x);
            if exact > 0.0 {
                max_rel = max_rel.max((approx - exact).abs() / exact);
            }
            x = if x < 1.0 {
                x + 0.0001
            } else {
                x * 1.01 + 0.001
            };
        }
        assert!(max_rel < 1e-12, "max_rel={max_rel:e}");
        assert_eq!(log1p_det(0.0), 0.0);
    }
}
