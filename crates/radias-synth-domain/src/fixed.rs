//! Fixed-point products used by original DSP algorithms, without machine state.

#[inline]
pub fn saturate(value: i64) -> i32 {
    value.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Only MIN16*MIN16 reaches 2^31, and the original saturates it to one below.
#[inline]
pub fn high_product(left: i16, right: i16) -> i64 {
    (i64::from(left) * i64::from(right) * 2).min(i32::MAX as i64)
}

/// Both halves are at least MIN16, so their sum is -65536 only when both are.
#[inline]
fn both_minimum(left: i32, right: i32) -> bool {
    left + right == 2 * i32::from(i16::MIN)
}

/// Exact equivalent of the original four-part Q31 product and both truncations.
#[inline]
pub fn multiply_q31(left: i32, right: i32) -> i64 {
    // floor((floor(x/2^16) + k)/2^16) == floor((x + k*2^16)/2^32).
    // Combining the partial products preserves both original floors. The
    // saturated high-half MIN16*MIN16 product needs a one-unit correction
    // throughout that entire pair of high halves, including nonzero low bits.
    let correction = both_minimum(left >> 16, right >> 16) as i64;
    ((i64::from(left) * i64::from(right)) >> 31) - correction
}

/// Exact equivalent of the original unsigned low-half product, its shift and
/// the signed high-half product: the high half contributes whole multiples of
/// 2^16, so floor((h*g*2^17 + l*g*2)/2^16) == floor(sample*g/2^15). The
/// saturated MIN16*MIN16 high product is one unit below, for every low half.
#[inline]
pub fn multiply_q15(sample: i32, gain: i16) -> i64 {
    let correction = both_minimum(sample >> 16, i32::from(gain)) as i64;
    multiply_q15_regular(sample, gain) - correction
}

/// `multiply_q15` for a gain other than MIN16, where no high product saturates.
#[inline]
pub(crate) fn multiply_q15_regular(sample: i32, gain: i16) -> i64 {
    (i64::from(sample) * i64::from(gain)) >> 15
}

/// saturate(multiply_q15(sample, gain) << shift) for a shift of at least one.
/// Where the MIN16*MIN16 correction applies the product is at least
/// 2^31 - 2^16, so with or without it the shifted product saturates to MAX.
#[inline]
pub(crate) fn saturate_shifted_q15(sample: i32, gain: i16, shift: u32) -> i32 {
    debug_assert!((1..=32).contains(&shift));
    saturate(multiply_q15_regular(sample, gain) << shift)
}

/// saturate(limit - |x|1|): x|1 is never MIN32, so its magnitude fits and is
/// positive, and only the lower bound can saturate.
#[inline]
pub(crate) fn below_limit(limit: i32, x: i32) -> i32 {
    let (difference, overflow) = limit.overflowing_sub((x | 1).abs());
    if overflow { i32::MIN } else { difference }
}

/// Accumulate low products before the single final shift, as the original mixer.
#[inline]
pub fn weighted_sum<const N: usize>(samples: [i32; N], weights: [i16; N]) -> i64 {
    // The high halves add whole multiples of 2^16 below the single shift, so
    // only the saturated MIN16*MIN16 high products need their unit back.
    let mut sum = 0i64;
    let mut corrections = 0i64;
    for (sample, gain) in samples.iter().zip(weights) {
        sum += i64::from(*sample) * i64::from(gain);
        corrections += both_minimum(*sample >> 16, i32::from(gain)) as i64;
    }
    (sum >> 15) - corrections
}
